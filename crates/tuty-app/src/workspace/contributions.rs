//! Native contributions that have a lifetime without owning a work surface.
use super::{WorkspaceView, commands::Origin};
use gpui_kit::{assets::IconName, *};
use std::{collections::HashMap, path::PathBuf, rc::Rc};
use tuty_extension::{BarItem, BarStatus, Command, Contribution, ContributionScope};
use tuty_protocol::{TabId, Tree, WorkspaceId};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Owner {
    Application,
    Window,
    Workspace(WorkspaceId),
    Tab(WorkspaceId, TabId),
}

impl Owner {
    fn resolve(scope: ContributionScope, origin: Origin) -> Option<Self> {
        Some(match scope {
            ContributionScope::Application => Self::Application,
            ContributionScope::Window => Self::Window,
            ContributionScope::Workspace => Self::Workspace(origin.workspace?),
            ContributionScope::Tab => Self::Tab(origin.workspace?, origin.tab?),
        })
    }

    fn exists(self, tree: &Tree) -> bool {
        match self {
            Self::Application | Self::Window => true,
            Self::Workspace(workspace) => tree.workspace(workspace).is_some(),
            Self::Tab(workspace, tab) => tree
                .workspace(workspace)
                .is_some_and(|workspace| workspace.tabs().any(|entry| entry.id == tab)),
        }
    }
}

pub(super) struct Registration {
    pub key: &'static str,
    pub title: &'static str,
    pub icon: IconName,
    pub items: &'static [BarItem],
    pub commands: &'static [Command],
    scope: ContributionScope,
    create: fn(Option<PathBuf>, &mut App) -> Rc<dyn Hosted>,
}

impl Registration {
    const fn of<T: Contribution>() -> Self {
        Self {
            key: T::KEY,
            title: T::TITLE,
            icon: T::ICON,
            items: T::BAR_ITEMS,
            commands: T::COMMANDS,
            scope: T::SCOPE,
            create: |root, cx| Rc::new(cx.new(|cx| T::new(root, cx))),
        }
    }
}

const CONTRIBUTIONS: &[Registration] = &[Registration::of::<tuty_usage_limits::UsageLimits>()];

impl Registration {
    pub(super) fn project_scoped(&self) -> bool {
        matches!(
            self.scope,
            ContributionScope::Workspace | ContributionScope::Tab
        )
    }
}

pub(super) fn registrations() -> impl Iterator<Item = &'static Registration> {
    CONTRIBUTIONS.iter()
}

pub(super) fn bar_origin(key: &str, origin: Origin) -> Origin {
    match registrations()
        .find(|entry| entry.key == key)
        .map(|entry| entry.scope)
    {
        Some(ContributionScope::Application | ContributionScope::Window) => Origin::default(),
        Some(ContributionScope::Tab) => Origin {
            workspace: origin.workspace,
            tab: origin.tab,
            ..Origin::default()
        },
        Some(ContributionScope::Workspace) | None => Origin {
            workspace: origin.workspace,
            ..Origin::default()
        },
    }
}

pub(crate) fn start(
    socket: PathBuf,
    enabled: &crate::settings::projects::EnabledExtensions,
    cx: &mut App,
) {
    if CONTRIBUTIONS.is_empty() {
        return;
    }
    let instances = SharedContributions::with_application(registrations(), enabled, cx);
    cx.set_global(instances);
    if !registrations().any(Registration::project_scoped) {
        return;
    }
    cx.spawn(async move |cx| {
        let executor = cx.background_executor().clone();
        let mut client = None;
        let mut revisions: Option<(u64, u64)> = None;
        loop {
            let path = socket.clone();
            let (next, layout) = executor
                .spawn(async move {
                    let Some(mut client) =
                        client.or_else(|| tuty_client::Client::connect(&path).ok())
                    else {
                        return (None, None);
                    };
                    match client.request(tuty_protocol::Request::Tree {
                        revision: revisions.map(|(tree, _)| tree),
                        activity_revision: revisions.map(|(_, activity)| activity),
                    }) {
                        Ok(tuty_protocol::Response::Layout(layout)) => (Some(client), Some(layout)),
                        Ok(_) => (Some(client), None),
                        Err(_) => (None, None),
                    }
                })
                .await;
            client = next;
            if client.is_none() {
                revisions = None;
            }
            if let Some(layout) = layout {
                revisions = Some((layout.tree.revision, layout.activity_revision));
                cx.update(|cx| {
                    cx.global_mut::<SharedContributions>()
                        .observe_tree(&layout.tree)
                });
            }
            executor.timer(std::time::Duration::from_millis(250)).await;
        }
    })
    .detach();
}

trait Hosted {
    fn status(&self, item: &str, cx: &App) -> BarStatus;
    fn available(&self, command: &str, cx: &App) -> bool;
    fn invoke(&self, command: &str, window: Option<&mut Window>, cx: &mut App);
    fn observe(&self, cx: &mut Context<WorkspaceView>) -> Subscription;
}

impl<T: Contribution> Hosted for Entity<T> {
    fn status(&self, item: &str, cx: &App) -> BarStatus {
        self.read(cx).status(item, cx)
    }

    fn available(&self, command: &str, cx: &App) -> bool {
        self.read(cx).available(command, cx)
    }

    fn invoke(&self, command: &str, window: Option<&mut Window>, cx: &mut App) {
        self.update(cx, |state, cx| state.invoke(command, window, cx));
    }

    fn observe(&self, cx: &mut Context<WorkspaceView>) -> Subscription {
        cx.observe(self, |_, _, cx| cx.notify())
    }
}

type Key = (&'static str, Owner);
type Instances = HashMap<Key, Rc<dyn Hosted>>;

#[derive(Default)]
struct SharedContributions {
    instances: Instances,
    revision: Option<u64>,
}
impl Global for SharedContributions {}
impl SharedContributions {
    fn with_application(
        entries: impl Iterator<Item = &'static Registration>,
        enabled: &crate::settings::projects::EnabledExtensions,
        cx: &mut App,
    ) -> Self {
        let mut instances = Self::default();
        for entry in entries.filter(|entry| entry.scope == ContributionScope::Application) {
            if enabled.0.get(entry.key).copied().unwrap_or(true) {
                instances
                    .instances
                    .insert((entry.key, Owner::Application), (entry.create)(None, cx));
            }
        }
        instances
    }

    fn observe_tree(&mut self, tree: &Tree) {
        if self
            .revision
            .is_some_and(|revision| tree.revision <= revision)
        {
            return;
        }
        self.revision = Some(tree.revision);
        self.instances.retain(|(_, owner), _| owner.exists(tree));
    }
}

#[derive(Default)]
pub(super) struct Contributions {
    window: Instances,
    active: HashMap<Key, (Rc<dyn Hosted>, Subscription)>,
}

impl WorkspaceView {
    fn contribution_allowed(&self, id: &str, owner: Owner, cx: &App) -> bool {
        match owner {
            Owner::Application | Owner::Window => crate::settings::current(cx)
                .extensions
                .0
                .get(id)
                .copied()
                .unwrap_or(true),
            Owner::Workspace(workspace) | Owner::Tab(workspace, _) => self
                .layout
                .as_ref()
                .and_then(|layout| layout.tree.workspace(workspace))
                .is_some_and(|workspace| self.project_extension_enabled(workspace, id, cx)),
        }
    }

    pub(crate) fn sync_contributions(&mut self, cx: &mut Context<Self>) {
        let usage_limits_enabled = self.contribution_allowed(
            crate::settings::extension_bar::ExtensionItem::USAGE_LIMITS.owner(),
            Owner::Application,
            cx,
        );
        tuty_usage_limits::UsageLimits::set_enabled(usage_limits_enabled, cx);
        if CONTRIBUTIONS.is_empty() {
            return;
        }
        if !cx.has_global::<SharedContributions>() {
            cx.set_global(SharedContributions::default());
        }
        if let Some(layout) = &self.layout {
            let shared = cx.global_mut::<SharedContributions>();
            if shared
                .revision
                .is_some_and(|revision| layout.tree.revision < revision)
            {
                return;
            }
            shared.observe_tree(&layout.tree);
        }
        let origin = self.origin();
        let wanted = registrations()
            .filter_map(|entry| {
                let owner = Owner::resolve(entry.scope, origin)?;
                self.contribution_allowed(entry.key, owner, cx)
                    .then_some((entry, owner))
            })
            .collect::<Vec<_>>();
        self.contributions.active.retain(|key, _| {
            wanted
                .iter()
                .any(|(entry, owner)| *key == (entry.key, *owner))
        });
        for (entry, owner) in wanted {
            let key = (entry.key, owner);
            if self.contributions.active.contains_key(&key) {
                continue;
            }
            let previous = if owner == Owner::Window {
                self.contributions.window.get(&key)
            } else {
                cx.global::<SharedContributions>().instances.get(&key)
            };
            let instance = previous.cloned().unwrap_or_else(|| {
                let root = match owner {
                    Owner::Workspace(_) | Owner::Tab(..) => {
                        self.active().map(|workspace| workspace.root.clone())
                    }
                    Owner::Application | Owner::Window => None,
                };
                let instance = (entry.create)(root, cx);
                if owner == Owner::Window {
                    self.contributions.window.insert(key, instance.clone());
                } else {
                    cx.global_mut::<SharedContributions>()
                        .instances
                        .insert(key, instance.clone());
                }
                instance
            });
            let subscription = instance.observe(cx);
            self.contributions
                .active
                .insert(key, (instance, subscription));
        }
    }

    pub(super) fn bar_item_origin(
        &self,
        item: crate::settings::extension_bar::ExtensionItem,
    ) -> Origin {
        bar_origin(item.owner(), self.origin())
    }

    pub(super) fn bar_item_enabled(
        &self,
        item: crate::settings::extension_bar::ExtensionItem,
        cx: &App,
    ) -> bool {
        if registrations().any(|entry| entry.key == item.owner()) {
            self.contribution(item.owner(), self.origin(), cx).is_some()
        } else {
            self.active()
                .is_some_and(|workspace| self.extension_enabled(workspace, item, cx))
        }
    }

    pub(super) fn contribution_status(&self, key: &str, item: &str, cx: &App) -> Option<BarStatus> {
        let (_, instance) = self.contribution(key, self.origin(), cx)?;
        Some(instance.status(item, cx))
    }

    pub(super) fn contribution_commands<'a>(
        &'a self,
        origin: Origin,
        cx: &'a App,
    ) -> impl Iterator<Item = (&'static Registration, &'static Command)> + 'a {
        registrations().flat_map(move |entry| {
            self.contribution(entry.key, origin, cx)
                .into_iter()
                .flat_map(move |(_, state)| {
                    entry
                        .commands
                        .iter()
                        .filter(move |command| state.available(command.id, cx))
                        .map(move |command| (entry, command))
                })
        })
    }

    pub(super) fn invoke_contribution(
        &self,
        key: &str,
        id: &str,
        origin: Origin,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some((entry, instance)) = self.contribution(key, origin, cx) else {
            return;
        };
        if entry.commands.iter().any(|command| command.id == id) && instance.available(id, cx) {
            crate::command_history::record(cx, format!("contribution:{key}:{id}"));
            instance.clone().invoke(id, Some(window), cx);
        }
    }

    fn contribution(
        &self,
        key: &str,
        origin: Origin,
        cx: &App,
    ) -> Option<(&'static Registration, &Rc<dyn Hosted>)> {
        let entry = registrations().find(|entry| entry.key == key)?;
        let owner = Owner::resolve(entry.scope, origin)?;
        if Owner::resolve(entry.scope, self.origin()) != Some(owner)
            || !self.contribution_allowed(key, owner, cx)
        {
            return None;
        }
        let (instance, _) = self.contributions.active.get(&(entry.key, owner))?;
        Some((entry, instance))
    }
}

#[cfg(test)]
mod tests {
    use super::{Origin, Owner, Registration, SharedContributions};
    use gpui_kit::{App, Context, TestAppContext, assets::IconName};
    use std::{path::PathBuf, rc::Rc};
    use tuty_extension::{
        BarDisplay, BarItem, BarStatus, Command, Contribution, ContributionScope,
    };
    use tuty_protocol::{TabId, Tree, WorkspaceId};

    struct PanelFixture;

    impl Contribution for PanelFixture {
        const KEY: &'static str = "fixture-panel";
        const TITLE: &'static str = "Panel fixture";
        const ICON: IconName = IconName::LayoutGrid;
        const SCOPE: ContributionScope = ContributionScope::Tab;
        const BAR_ITEMS: &'static [BarItem] = &[
            BarItem {
                id: "fixture-first",
                label: "First",
                icon: Self::ICON,
                default_display: BarDisplay::Icon,
                popover: None,
                command: None,
                indicator: false,
                custom: None,
                read_status_in_icon_mode: false,
                read_status: None,
            },
            BarItem {
                id: "fixture-second",
                label: "Second",
                icon: Self::ICON,
                default_display: BarDisplay::Text,
                popover: None,
                command: None,
                indicator: false,
                custom: None,
                read_status_in_icon_mode: false,
                read_status: None,
            },
        ];

        fn new(_: Option<PathBuf>, _: &mut Context<Self>) -> Self {
            Self
        }

        fn status(&self, item: &str, _: &App) -> BarStatus {
            BarStatus {
                text: item.into(),
                ..Default::default()
            }
        }
    }

    struct CommandFixture;

    impl Contribution for CommandFixture {
        const KEY: &'static str = "fixture-command";
        const TITLE: &'static str = "Command fixture";
        const ICON: IconName = IconName::Command;
        const SCOPE: ContributionScope = ContributionScope::Application;
        const COMMANDS: &'static [Command] = &[Command {
            id: "execute",
            title: "Execute",
            shortcut: "",
        }];

        fn new(_: Option<PathBuf>, _: &mut Context<Self>) -> Self {
            Self
        }
    }

    #[gpui_kit::test]
    fn native_registration_does_not_require_a_surface(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let panel = Registration::of::<PanelFixture>();
            assert!(panel.commands.is_empty());
            let instance = (panel.create)(None, cx);
            for item in panel.items {
                assert_eq!(instance.status(item.id, cx).text, item.id);
            }

            let command = Registration::of::<CommandFixture>();
            assert!(command.items.is_empty());
            assert!((command.create)(None, cx).available(command.commands[0].id, cx));
        });
    }

    #[gpui_kit::test]
    fn application_start_and_layout_reaping_do_not_require_a_window(cx: &mut TestAppContext) {
        static COMMAND: Registration = Registration::of::<CommandFixture>();
        cx.update(|cx| {
            let mut shared = SharedContributions::with_application(
                std::iter::once(&COMMAND),
                &crate::settings::projects::EnabledExtensions::default(),
                cx,
            );
            let app = shared
                .instances
                .get(&(COMMAND.key, Owner::Application))
                .unwrap();
            app.invoke("execute", None, cx);
            let workspace = WorkspaceId::new();
            let tab = TabId::new();
            let panel =
                (Registration::of::<PanelFixture>().create)(Some(PathBuf::from("/project")), cx);
            let released = Rc::downgrade(&panel);
            shared
                .instances
                .insert((PanelFixture::KEY, Owner::Tab(workspace, tab)), panel);
            shared.observe_tree(&Tree::default());
            assert!(released.upgrade().is_none());
            assert!(
                shared
                    .instances
                    .contains_key(&(COMMAND.key, Owner::Application))
            );
        });
    }

    #[gpui_kit::test]
    fn older_layout_does_not_evict_a_tab_observed_by_the_window(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let workspace = WorkspaceId::new();
            let tab = TabId::new();
            let surface = tuty_protocol::SurfaceId::new();
            let newer = Tree {
                revision: 3,
                workspaces: vec![tuty_protocol::Workspace {
                    id: workspace,
                    name: "Project".into(),
                    root: "/project".into(),
                    tabs: vec![tuty_protocol::Tab {
                        id: tab,
                        name: "B".into(),
                        automatic_title: true,
                        context: None,
                        left: surface,
                        right: None,
                        split_axis: Default::default(),
                        split_hidden: false,
                        focus: surface,
                        ratio: 500,
                    }],
                    fullscreen_tools: Vec::new(),
                    active_tab: Some(tab),
                    collapsed: None,
                }],
                ..Tree::default()
            };
            let mut shared = SharedContributions::default();
            shared.observe_tree(&newer);
            let key = (PanelFixture::KEY, Owner::Tab(workspace, tab));
            let active = (Registration::of::<PanelFixture>().create)(None, cx);
            let identity = Rc::downgrade(&active);
            shared.instances.insert(key, active.clone());
            shared.observe_tree(&Tree {
                revision: 2,
                ..Tree::default()
            });
            drop(active);
            assert!(Rc::ptr_eq(
                shared.instances.get(&key).unwrap(),
                &identity.upgrade().unwrap()
            ));
            shared.observe_tree(&Tree {
                revision: 4,
                ..Tree::default()
            });
            assert!(identity.upgrade().is_none());
        });
    }

    #[test]
    fn scopes_resolve_to_distinct_owners() {
        let workspace = WorkspaceId::new();
        let tab = TabId::new();
        let origin = Origin {
            workspace: Some(workspace),
            tab: Some(tab),
            ..Origin::default()
        };
        assert_eq!(
            Owner::resolve(ContributionScope::Application, origin),
            Some(Owner::Application)
        );
        assert_eq!(
            Owner::resolve(ContributionScope::Window, origin),
            Some(Owner::Window)
        );
        assert_eq!(
            Owner::resolve(ContributionScope::Workspace, origin),
            Some(Owner::Workspace(workspace))
        );
        assert_eq!(
            Owner::resolve(ContributionScope::Tab, origin),
            Some(Owner::Tab(workspace, tab))
        );
        assert_eq!(
            Owner::resolve(ContributionScope::Tab, Origin::workspace(workspace)),
            None
        );
        assert!(!Owner::Workspace(workspace).exists(&Tree::default()));
        assert!(!Owner::Tab(workspace, tab).exists(&Tree::default()));
    }
}
