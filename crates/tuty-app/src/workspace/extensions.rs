//! A surface ID names a live view. Placement and visibility never construct a second one.
use super::{OpenPalette, WorkspaceView, close::PendingClose};
use gpui_kit::{
    assets::IconName,
    component::{
        Sizable, WindowExt,
        button::{Button, ButtonVariants},
        dialog::{DialogEntrance, DialogId},
    },
    *,
};
use std::path::PathBuf;
use tuty_editor::Editor;
use tuty_extension::{Command, Event, Extension, Intent};
use tuty_protocol::{Launch, Layout, LayoutAction, Placement, Request, SurfaceId, WorkspaceId};

struct Registration {
    key: &'static str,
    title: &'static str,
    icon: IconName,
    bar_items: &'static [tuty_extension::BarItem],
    invoke: fn(
        &mut WorkspaceView,
        WorkspaceId,
        Option<Intent>,
        bool,
        &mut Window,
        &mut Context<WorkspaceView>,
    ),
    create: fn(PathBuf, &mut Window, &mut Context<WorkspaceView>) -> Instance,
}

impl Registration {
    const fn of<T: Extension>() -> Self {
        Self {
            key: T::KEY,
            title: T::TITLE,
            icon: T::ICON,
            bar_items: T::BAR_ITEMS,
            invoke: WorkspaceView::invoke_extension::<T>,
            create: create::<T>,
        }
    }
}

const EXTENSIONS: &[Registration] = &[
    Registration::of::<tuty_git::Git>(),
    Registration::of::<Editor>(),
];

pub(crate) fn registered_extensions() -> impl Iterator<Item = (&'static str, &'static str)> {
    EXTENSIONS
        .iter()
        .map(|extension| (extension.key, extension.title))
        .chain(super::contributions::registrations().map(|entry| (entry.key, entry.title)))
}
pub(crate) fn registered_project_extensions() -> impl Iterator<Item = (&'static str, &'static str)>
{
    EXTENSIONS
        .iter()
        .map(|extension| (extension.key, extension.title))
        .chain(
            super::contributions::registrations()
                .filter(|entry| entry.project_scoped())
                .map(|entry| (entry.key, entry.title)),
        )
}

pub(crate) fn registered_bar_items()
-> impl Iterator<Item = (&'static str, &'static tuty_extension::BarItem)> {
    EXTENSIONS
        .iter()
        .flat_map(|extension| {
            extension
                .bar_items
                .iter()
                .map(move |item| (extension.key, item))
        })
        .chain(
            super::contributions::registrations()
                .flat_map(|entry| entry.items.iter().map(move |item| (entry.key, item))),
        )
}

/// Erase only at the host boundary. Extension implementations work with typed GPUI contexts.
trait Hosted {
    fn view(&self) -> AnyView;
    fn focus(&self, cx: &App) -> FocusHandle;
    fn title(&self, cx: &App) -> String;
    fn bar_status(&self, cx: &App) -> tuty_extension::BarStatus;
    fn visible(&self, visible: bool, cx: &mut App);
    fn available(&self, command: &str, cx: &App) -> bool;
    fn handle(&self, intent: Intent, window: &mut Window, cx: &mut App);
    fn needs_confirmation(&self, cx: &App) -> bool;
    fn draft_paths(&self, cx: &App) -> Vec<PathBuf>;
    fn prepare_close(&self, window: &mut Window, cx: &mut App) -> Task<bool>;
}

impl<T: Extension> Hosted for Entity<T> {
    fn view(&self) -> AnyView {
        self.clone().into()
    }
    fn focus(&self, cx: &App) -> FocusHandle {
        self.focus_handle(cx)
    }
    fn title(&self, cx: &App) -> String {
        self.read(cx).title(cx)
    }
    fn bar_status(&self, cx: &App) -> tuty_extension::BarStatus {
        self.read(cx).bar_status(cx)
    }
    fn visible(&self, visible: bool, cx: &mut App) {
        self.update(cx, |v, cx| v.visible(visible, cx));
    }
    fn available(&self, command: &str, cx: &App) -> bool {
        self.read(cx).available(command, cx)
    }
    fn handle(&self, intent: Intent, window: &mut Window, cx: &mut App) {
        self.update(cx, |v, cx| v.handle(intent, window, cx));
    }
    fn needs_confirmation(&self, cx: &App) -> bool {
        self.read(cx).needs_confirmation(cx)
    }

    fn draft_paths(&self, cx: &App) -> Vec<PathBuf> {
        self.read(cx).draft_paths()
    }
    fn prepare_close(&self, window: &mut Window, cx: &mut App) -> Task<bool> {
        self.update(cx, |v, cx| v.prepare_close(window, cx))
    }
}

/// Another client may close a clean view while this window has unsaved edits.
struct Recovery {
    workspace: WorkspaceId,
    root: PathBuf,
    extension: tuty_protocol::Extension,
    dialog: Option<DialogId>,
}

impl Recovery {
    fn dismiss(&mut self, window: &mut Window, cx: &mut App) {
        if let Some(dialog) = self.dialog.take() {
            window.close_dialog_by_id(dialog, cx);
        }
    }
}

pub(super) struct Instance {
    pub(super) key: &'static str,
    recovery: Option<Recovery>,
    content: Box<dyn Hosted>,
    bindings: Vec<(&'static Command, KeyBinding)>,
    _events: Subscription,
    visible: bool,
}

impl Instance {
    pub fn view(&self) -> AnyView {
        self.content.view()
    }
    pub fn title(&self, cx: &App) -> String {
        self.content.title(cx)
    }
    pub fn draft_paths(&self, cx: &App) -> Vec<PathBuf> {
        self.content.draft_paths(cx)
    }

    pub fn bar_status(&self, cx: &App) -> tuty_extension::BarStatus {
        self.content.bar_status(cx)
    }
    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.content.focus(cx).focus(window, cx);
    }
    pub fn commands<'a>(
        &'a self,
        cx: &'a App,
    ) -> impl Iterator<Item = (&'static Command, &'a KeyBinding)> + 'a {
        self.bindings
            .iter()
            .filter(|(cmd, _)| self.content.available(cmd.id, cx))
            .map(|(cmd, b)| (*cmd, b))
    }
}

fn create<T: Extension>(
    root: PathBuf,
    window: &mut Window,
    cx: &mut Context<WorkspaceView>,
) -> Instance {
    let view = cx.new(|cx| T::new(root, window, cx));
    let events = cx.subscribe_in(&view, window, move |host, source, event, window, cx| {
        if matches!(event, Event::StatusChanged | Event::FileSaved(_)) {
            if let Some(layout) = &host.layout
                && let Some(workspace) = layout.tree.workspaces.iter().find(|workspace| {
                    workspace.surfaces().any(|id| {
                        host.extensions.get(&id).is_some_and(|instance| {
                            instance.view().entity_id() == source.entity_id()
                        })
                    })
                })
            {
                let intent = match event {
                    Event::FileSaved(path) => Intent::FileSaved(path.clone()),
                    _ => Intent::DraftPaths(source.read(cx).draft_paths()),
                };
                host.update_git(layout, workspace, intent, window, cx);
            }
            cx.notify();
            return;
        }
        // Both panes of a split are visible. A late lookup from the
        // inactive one must not redirect keyboard input.
        if host.navigation.is_some()
            || !host.connected
            || !source.focus_handle(cx).contains_focused(window, cx)
        {
            return;
        }
        let Some(workspace) = host
            .active()
            .filter(|w| {
                let tool = host.fullscreen_surface();
                tool.into_iter()
                    .chain(
                        w.visible_tab()
                            .filter(|_| tool.is_none())
                            .into_iter()
                            .flat_map(|tab| tab.surfaces()),
                    )
                    .any(|id| {
                        host.extensions.get(&id).is_some_and(|instance| {
                            instance.view().entity_id() == source.entity_id()
                        })
                    })
            })
            .map(|w| w.id)
        else {
            return;
        };
        match event {
            Event::Open(location) => host.open_extension::<Editor>(
                workspace,
                Some(Intent::Open(location.clone())),
                window,
                cx,
            ),
            Event::ShowChanges(path) => host.open_extension::<tuty_git::Git>(
                workspace,
                Some(Intent::ShowChanges(path.clone())),
                window,
                cx,
            ),
            Event::OpenShell(directory) => host.navigate(
                Request::Launch(Launch {
                    workspace,
                    cwd: Some(directory.clone()),
                    placement: Placement::Tab,
                    name: None,
                    program: None,
                    args: vec![],
                }),
                window,
                cx,
            ),
            Event::OpenTerminal {
                name,
                program,
                args,
            } => host.navigate(
                Request::Launch(Launch {
                    cwd: None,
                    workspace,
                    placement: Placement::Tab,
                    name: Some((*name).into()),
                    program: Some(program.clone()),
                    args: args.clone(),
                }),
                window,
                cx,
            ),
            Event::StatusChanged | Event::FileSaved(_) => {}
        }
    });
    let bindings = T::COMMANDS
        .iter()
        .map(|command| {
            (
                command,
                KeyBinding::new(command.shortcut, OpenPalette, None),
            )
        })
        .collect();
    Instance {
        key: T::KEY,
        recovery: None,
        content: Box::new(view),
        bindings,
        _events: events,
        visible: true,
    }
}

pub(super) struct Fullscreen {
    pub surface: SurfaceId,
    origin: super::Origin,
}

pub(super) struct PendingIntent {
    navigation: u64,
    workspace: WorkspaceId,
    key: &'static str,
    intent: Option<Intent>,
}

impl WorkspaceView {
    pub(super) fn extension_can_open(
        &self,
        workspace: &tuty_protocol::Workspace,
        item: crate::settings::extension_bar::ExtensionItem,
        cx: &App,
    ) -> bool {
        self.extension_enabled(workspace, item, cx)
            || workspace.surfaces().any(|id| {
                self.layout
                    .as_ref()
                    .and_then(|layout| layout.surface(id))
                    .and_then(|info| info.extension.as_ref())
                    .is_some_and(|kind| kind.key == item.owner())
            })
    }

    pub(super) fn sync_extension_preferences(&self, window: &mut Window, cx: &mut App) {
        let Some(layout) = &self.layout else {
            return;
        };
        for workspace in &layout.tree.workspaces {
            let paths = self
                .project_config(workspace.id)
                .and_then(|config| config.extensions.tools.get(Editor::KEY))
                .map_or_else(Vec::new, |tool| tool.exclude.clone());
            for id in workspace.surfaces() {
                if layout
                    .surface(id)
                    .and_then(|info| info.extension.as_ref())
                    .is_some_and(|kind| kind.key == Editor::KEY)
                    && let Some(view) = self.extensions.get(&id)
                {
                    view.content
                        .handle(Intent::EditorExclusions(paths.clone()), window, cx);
                }
            }
        }
    }

    fn update_git(
        &self,
        layout: &Layout,
        workspace: &tuty_protocol::Workspace,
        intent: Intent,
        window: &mut Window,
        cx: &mut App,
    ) {
        let instance = workspace.surfaces().find_map(|id| {
            let kind = layout.surface(id)?.extension.as_ref()?;
            (kind.key == tuty_git::Git::KEY)
                .then(|| self.extensions.get(&id))
                .flatten()
        });
        if let Some(instance) = instance {
            instance.content.handle(intent, window, cx);
        }
    }

    pub(super) fn extension_icon(&self, id: SurfaceId) -> Option<IconName> {
        let extension = self.layout.as_ref()?.surface(id)?.extension.as_ref()?;
        EXTENSIONS
            .iter()
            .find(|r| r.key == extension.key)
            .map(|r| r.icon)
    }

    pub(super) fn update_extensions(
        &mut self,
        layout: &Layout,
        closed_here: &[SurfaceId],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let visible: Vec<_> = layout
            .tree
            .active_workspace()
            .filter(|_| self.scenes.active.is_none())
            .into_iter()
            .flat_map(|workspace| {
                let tool = self.fullscreen.get(&workspace.id).map(|view| view.surface);
                tool.into_iter().chain(
                    workspace
                        .visible_tab()
                        .filter(|_| tool.is_none())
                        .into_iter()
                        .flat_map(|tab| tab.visible_surfaces()),
                )
            })
            .collect();
        self.extensions.retain(|id, instance| {
            if layout.surface(*id).is_none() {
                if closed_here.contains(id) || !instance.content.needs_confirmation(cx) {
                    if let Some(recovery) = &mut instance.recovery {
                        recovery.dismiss(window, cx);
                    }
                    return false;
                }
                if instance.recovery.is_none()
                    && let Some(previous) = self.layout.as_ref()
                    && let Some(info) = previous.surface(*id)
                    && let Some(extension) = &info.extension
                    && let Some(owner) = previous
                        .tree
                        .workspaces
                        .iter()
                        .find(|ws| ws.surfaces().any(|s| s == *id))
                {
                    instance.recovery = Some(Recovery {
                        workspace: owner.id,
                        root: owner.root.clone(),
                        extension: extension.clone(),
                        dialog: None,
                    });
                }
            }
            let shown = visible.contains(id)
                || instance
                    .recovery
                    .as_ref()
                    .is_some_and(|r| r.dialog.is_some());
            if instance.visible != shown {
                instance.visible = shown;
                instance.content.visible(shown, cx);
            }
            true
        });
        for id in visible {
            let Some(info) = layout.surface(id) else {
                continue;
            };
            let Some(extension) = &info.extension else {
                continue;
            };
            if self.extensions.contains_key(&id) {
                continue;
            }
            let retained = self.extensions.iter().find_map(|(&old, instance)| {
                let r = instance.recovery.as_ref()?;
                (r.extension.key == extension.key
                    && r.root == info.directory
                    && (layout.tree.active == Some(r.workspace)
                        || layout.tree.workspace(r.workspace).is_none()))
                .then_some(old)
            });
            if let Some(old) = retained
                && let Some(mut view) = self.extensions.remove(&old)
            {
                if let Some(mut recovery) = view.recovery.take() {
                    recovery.dismiss(window, cx);
                }
                view.visible = true;
                view.content.visible(true, cx);
                self.extensions.insert(id, view);
            } else if let Some(registration) = EXTENSIONS.iter().find(|r| r.key == extension.key) {
                self.extensions.insert(
                    id,
                    (registration.create)(info.directory.clone(), window, cx),
                );
            }
        }
        if let Some(workspace) = layout.tree.active_workspace() {
            let paths = workspace
                .surfaces()
                .filter_map(|id| self.extensions.get(&id))
                .flat_map(|instance| instance.content.draft_paths(cx))
                .collect();
            self.update_git(layout, workspace, Intent::DraftPaths(paths), window, cx);
        }
    }

    pub(super) fn recovery_notice(&self, cx: &Context<Self>) -> Option<Div> {
        let (&id, recovery) = self
            .extensions
            .iter()
            .find_map(|(id, view)| Some((id, view.recovery.as_ref()?)))?;
        let title = format!(
            "{} was closed elsewhere. Your unsaved changes in {} are still here.",
            recovery.extension.title,
            recovery.root.display()
        );
        let workspace = recovery.workspace;
        let extension = recovery.extension.clone();
        let reopen = self.connected && self.layout.as_ref()?.tree.workspace(workspace).is_some();
        Some(
            self.notice("recovery-notice", title, false, cx)
                .children(reopen.then(|| {
                    Button::new("recover-view")
                        .small()
                        .outline()
                        .label("Reopen")
                        .on_click(cx.listener(move |host, _, window, cx| {
                            if host.navigation.is_none()
                                && host
                                    .extensions
                                    .get(&id)
                                    .is_some_and(|v| v.recovery.is_some())
                            {
                                host.reveal_extension(
                                    workspace,
                                    extension.clone(),
                                    None,
                                    window,
                                    cx,
                                );
                            }
                        }))
                }))
                .child(
                    Button::new("inspect-view")
                        .small()
                        .ghost()
                        .label("Review changes…")
                        .on_click(cx.listener(move |host, _, window, cx| {
                            host.inspect_draft(id, window, cx);
                        })),
                ),
        )
    }

    /// The original workspace may no longer exist. Present the live editor
    /// locally so a failed save leaves the error and the editable text together.
    fn inspect_draft(&mut self, id: SurfaceId, window: &mut Window, cx: &mut Context<Self>) {
        if self.confirming || window.has_active_dialog(cx) {
            return;
        }
        let Some(instance) = self.extensions.get_mut(&id) else {
            return;
        };
        let Some(recovery) = &mut instance.recovery else {
            return;
        };
        let title = format!("Unsaved changes · {}", recovery.root.display());
        let content = instance.content.view();
        let host = cx.weak_entity();
        recovery.dialog = Some(window.open_dialog(cx, move |dialog, window, _| {
            let close = host.clone();
            let review = host.clone();
            let size = window.viewport_size();
            dialog
                .title(div().truncate().child(title.clone()))
                .width((size.width - px(64.)).clamp(px(240.), px(1100.)))
                .margin_top(px(24.))
                .overlay_closable(false)
                .entrance(DialogEntrance::None)
                .on_close(move |_, window, cx| {
                    let close = close.clone();
                    window.defer(cx, move |window, cx| {
                        let _ = close.update(cx, |host, cx| {
                            if let Some(instance) = host.extensions.get_mut(&id)
                                && let Some(recovery) = &mut instance.recovery
                            {
                                recovery.dialog = None;
                                instance.visible = false;
                                instance.content.visible(false, cx);
                            }
                            if !window.has_active_dialog(cx) {
                                host.restore_focus(window, cx);
                            }
                        });
                    });
                })
                .child(
                    div()
                        .h((size.height - px(184.)).max(px(100.)))
                        .child(content.clone()),
                )
                .footer(
                    Button::new("review-view")
                        .label("Save or discard…")
                        .on_click(move |_, window, cx| {
                            let _ =
                                review.update(cx, |host, cx| host.resolve_draft(id, window, cx));
                        }),
                )
        }));
        instance.visible = true;
        instance.content.visible(true, cx);
        instance.focus(window, cx);
    }

    fn resolve_draft(&mut self, id: SurfaceId, window: &mut Window, cx: &mut Context<Self>) {
        if self.confirming {
            return;
        }
        let Some(view) = self.extensions.get(&id).filter(|v| v.recovery.is_some()) else {
            return;
        };
        self.confirming = true;
        let decision = view.content.prepare_close(window, cx);
        cx.spawn_in(window, async move |host, cx| {
            let close = decision.await;
            let _ = host.update_in(cx, |v, window, cx| {
                v.confirming = false;
                if let Some(instance) = v.extensions.get_mut(&id)
                    && let Some(recovery) = &mut instance.recovery
                {
                    if close {
                        recovery.dismiss(window, cx);
                        v.extensions.remove(&id);
                        v.restore_focus(window, cx);
                    } else if recovery.dialog.is_some() {
                        instance.focus(window, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn open_extension<T: Extension>(
        &mut self,
        workspace: WorkspaceId,
        intent: Option<Intent>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.invoke_extension::<T>(workspace, intent, true, window, cx);
    }

    pub(super) fn open_registered_tool(
        &mut self,
        key: &str,
        workspace: WorkspaceId,
        toggle: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active().is_none_or(|active| active.id != workspace)
            || self.navigation.is_some()
            || !self.connected
            || (toggle && self.dashboard.is_some())
        {
            return;
        }
        if let Some(registration) = EXTENSIONS
            .iter()
            .find(|registration| registration.key == key)
        {
            if self.dismiss_dashboard(cx) {
                self.restore_focus(window, cx);
                cx.notify();
            }
            (registration.invoke)(self, workspace, None, toggle, window, cx);
        }
    }

    fn invoke_extension<T: Extension>(
        &mut self,
        workspace: WorkspaceId,
        intent: Option<Intent>,
        toggle: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.navigation.is_some() || !self.connected {
            return;
        }
        let allowed = self
            .layout
            .as_ref()
            .and_then(|layout| layout.tree.workspace(workspace))
            .is_some_and(|workspace| {
                self.project_extension_enabled(workspace, T::KEY, cx)
                    || workspace.surfaces().any(|id| {
                        self.layout
                            .as_ref()
                            .and_then(|layout| layout.surface(id))
                            .and_then(|info| info.extension.as_ref())
                            .is_some_and(|extension| extension.key == T::KEY)
                    })
            });
        if !allowed {
            self.message = format!("{} is disabled in this workspace.", T::TITLE);
            cx.notify();
            return;
        }
        let invoked_from_scratch = self.scratch.surface().is_some();
        self.hide_scratch(window, cx);
        if toggle
            && !invoked_from_scratch
            && intent.is_none()
            && self.fullscreen_surface().is_some_and(|id| {
                self.layout
                    .as_ref()
                    .and_then(|layout| layout.surface(id))
                    .and_then(|info| info.extension.as_ref())
                    .is_some_and(|extension| extension.key == T::KEY)
            })
            && self.active().is_some_and(|item| item.id == workspace)
        {
            self.hide_fullscreen(window, cx);
            return;
        }
        if let Some(instance) = self.focused_extension(workspace, T::KEY) {
            instance.focus(window, cx);
            if let Some(intent) = intent {
                instance.content.handle(intent, window, cx);
            }
            return;
        }
        let extension = tuty_protocol::Extension {
            key: T::KEY.into(),
            title: T::TITLE.into(),
        };
        self.reveal_extension(workspace, extension, intent, window, cx);
    }

    fn reveal_extension(
        &mut self,
        workspace: WorkspaceId,
        extension: tuty_protocol::Extension,
        intent: Option<Intent>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(key) = EXTENSIONS
            .iter()
            .find(|registration| registration.key == extension.key)
            .map(|registration| registration.key)
        else {
            return;
        };
        self.navigate(
            Request::Layout(LayoutAction::OpenExtension {
                workspace,
                extension,
            }),
            window,
            cx,
        );
        if let Some(nav) = &self.navigation {
            self.pending_intent = Some(PendingIntent {
                navigation: nav.id,
                workspace,
                key,
                intent,
            });
        }
    }

    fn focused_extension(&self, workspace: WorkspaceId, key: &str) -> Option<&Instance> {
        if self.scenes.active.is_some() {
            return None;
        }
        let item = self.active().filter(|w| w.id == workspace)?;
        let id = self.fullscreen_surface().or_else(|| item.focused())?;
        let extension = self.layout.as_ref()?.surface(id)?.extension.as_ref()?;
        self.extensions.get(&id).filter(|_| extension.key == key)
    }

    pub(super) fn deliver_intent(
        &mut self,
        navigation: Option<u64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pending) = self
            .pending_intent
            .take()
            .filter(|pending| Some(pending.navigation) == navigation)
        else {
            return;
        };
        let Some(layout) = self.layout.as_ref() else {
            return;
        };
        let Some(workspace) = layout
            .tree
            .active_workspace()
            .filter(|item| item.id == pending.workspace)
        else {
            return;
        };
        let fullscreen = workspace.fullscreen_tools.iter().copied().find(|&id| {
            layout
                .surface(id)
                .and_then(|info| info.extension.as_ref())
                .is_some_and(|extension| extension.key == pending.key)
        });
        if let Some(surface) = fullscreen {
            let origin = self
                .fullscreen
                .get(&pending.workspace)
                .map_or_else(|| self.origin(), |view| view.origin);
            self.fullscreen
                .insert(pending.workspace, Fullscreen { surface, origin });
        } else {
            self.fullscreen.remove(&pending.workspace);
        }
        self.refresh_presentation(window, cx);
        if let Some(intent) = pending.intent
            && let Some(view) = self.focused_extension(pending.workspace, pending.key)
        {
            view.content.handle(intent, window, cx);
        }
    }

    pub(super) fn move_tool(
        &mut self,
        surface: SurfaceId,
        placement: Placement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = self.active().map(|workspace| workspace.id) else {
            return;
        };
        let key = self
            .layout
            .as_ref()
            .and_then(|layout| layout.surface(surface))
            .and_then(|info| info.extension.as_ref())
            .and_then(|extension| {
                EXTENSIONS
                    .iter()
                    .find(|registration| registration.key == extension.key)
            })
            .map(|registration| registration.key);
        let Some(key) = key else {
            return;
        };
        self.navigate(
            Request::Layout(LayoutAction::Move { surface, placement }),
            window,
            cx,
        );
        if let Some(nav) = &self.navigation {
            self.pending_intent = Some(PendingIntent {
                navigation: nav.id,
                workspace,
                key,
                intent: None,
            });
        }
    }

    pub(super) fn close_fullscreen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(target) = self
            .layout
            .as_ref()
            .and_then(|layout| layout.close_tool(self.active()?.id, self.fullscreen_surface()?))
        {
            self.close_with_extensions(Some(PendingClose::Single(target)), window, cx);
        }
    }

    pub(super) fn fullscreen_surface(&self) -> Option<SurfaceId> {
        if self.scenes.active.is_some() {
            return None;
        }
        self.fullscreen
            .get(&self.active()?.id)
            .map(|view| view.surface)
    }

    pub(super) fn fullscreen_return(&self) -> Option<(&tuty_protocol::Tab, SurfaceId)> {
        let workspace = self.active()?;
        let origin = self.fullscreen.get(&workspace.id)?.origin;
        if let Some(surface) = origin.surface
            && let Some(tab) = workspace
                .tabs()
                .find(|tab| tab.surfaces().any(|id| id == surface))
        {
            return Some((tab, surface));
        }
        let tab = workspace
            .tabs()
            .find(|tab| Some(tab.id) == origin.tab)
            .or_else(|| workspace.visible_tab())?;
        Some((tab, tab.focus))
    }

    pub(super) fn hide_fullscreen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(workspace) = self.active().map(|item| item.id) else {
            return;
        };
        let return_surface = self.fullscreen_return().map(|(_, surface)| surface);
        if self.fullscreen.remove(&workspace).is_none() {
            return;
        }
        if let Some(surface) =
            return_surface.filter(|&surface| self.origin().surface != Some(surface))
        {
            self.navigate(Request::Layout(LayoutAction::Focus { surface }), window, cx);
        } else {
            self.refresh_presentation(window, cx);
        }
    }

    fn refresh_presentation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(layout) = self.layout.clone() {
            self.apply(
                super::connection::Update {
                    layout: Some(layout),
                    ..Default::default()
                },
                window,
                cx,
            );
        }
        self.restore_focus(window, cx);
        cx.notify();
    }

    pub(super) fn extension_command(
        &mut self,
        surface: SurfaceId,
        id: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.restore_focus(window, cx);
        if self.presented_focus() == Some(surface)
            && self.navigation.is_none()
            && let Some(instance) = self.extensions.get(&surface)
            && instance.content.available(id, cx)
        {
            crate::command_history::record(cx, format!("extension:{}:{id}", instance.key));
            instance.content.handle(Intent::Command(id), window, cx);
        } else {
            self.message = "This action is no longer available.".into();
            cx.notify();
        }
    }

    pub(super) fn close_file_or_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.navigation.is_some() || self.confirming {
            return;
        }
        if self.zoomed.take().is_some() {
            cx.notify();
            return;
        }
        if self.dashboard.is_some() {
            self.toggle_dashboard(window, cx);
            return;
        }
        if self.picker.take().is_some() {
            self.restore_focus(window, cx);
            cx.notify();
            return;
        }
        if let Some(id) = self.scenes.active {
            self.close_scene(id, window, cx);
            return;
        }
        if self.scratch.surface().is_some() {
            self.hide_scratch(window, cx);
            return;
        }
        if let Some(id) = self.fullscreen_surface().or_else(|| self.origin().surface)
            && let Some(view) = self.extensions.get(&id)
            && view.content.available("close", cx)
        {
            self.extension_command(id, "close", window, cx);
        } else if self.fullscreen_surface().is_some() {
            self.perform(super::Builtin::ReturnFromTool, window, cx);
        } else if self.origin().tab.is_some() {
            let command = if self.available(super::Builtin::ClosePane, cx) {
                super::Builtin::ClosePane
            } else {
                super::Builtin::CloseTab
            };
            self.perform(command, window, cx);
        } else if self.layout.as_ref().is_some_and(|l| {
            l.tree
                .workspaces
                .iter()
                .all(|w| w.tabs.is_empty() && w.fullscreen_tools.is_empty())
        }) {
            self.close_with_extensions(None, window, cx);
        }
    }

    pub(super) fn extension_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dashboard.is_some()
            || self.navigation.is_some()
            || self.palette.is_some()
            || self.rename.is_some()
            || self.menu.is_some()
            || window.has_active_dialog(cx)
        {
            return;
        }
        let Some(surface) = self.presented_focus() else {
            return;
        };
        let Some(instance) = self.extensions.get(&surface) else {
            return;
        };
        let matched = instance
            .commands(cx)
            .find(|(_, b)| {
                b.match_keystrokes(std::slice::from_ref(&event.keystroke)) == Some(false)
            })
            .map(|(command, _)| command.id);
        if let Some(id) = matched {
            if !event.is_held {
                self.extension_command(surface, id, window, cx);
            }
            cx.stop_propagation();
        }
    }

    pub(super) fn needs_confirmation(&self, cx: &App) -> bool {
        self.extensions
            .values()
            .any(|e| e.content.needs_confirmation(cx))
    }

    /// Check all affected native views before asking the server to stop any sibling shells.
    pub(crate) fn close_with_extensions(
        &mut self,
        target: Option<PendingClose>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.confirming {
            if target.is_none() {
                crate::cancel_quit(cx);
            }
            return;
        }
        let ids: Vec<_> = self
            .extensions
            .iter()
            .filter(|(id, instance)| {
                target
                    .as_ref()
                    .is_none_or(|t| t.surfaces().any(|s| s == **id))
                    && instance.content.needs_confirmation(cx)
            })
            .map(|(id, _)| *id)
            .collect();
        if ids.is_empty() {
            self.finish_close(target, window, cx);
            return;
        }
        self.confirming = true;
        cx.spawn_in(window, async move |host, cx| {
            let mut allow = true;
            for id in ids {
                let Ok(Some(task)) = host.update_in(cx, |view, w, cx| {
                    view.extensions
                        .get(&id)
                        .map(|instance| instance.content.prepare_close(w, cx))
                }) else {
                    allow = false;
                    break;
                };
                if !task.await {
                    allow = false;
                    break;
                }
            }
            let _ = host.update_in(cx, |v, w, cx| {
                v.confirming = false;
                if allow {
                    v.finish_close(target, w, cx);
                } else {
                    if target.is_none() {
                        crate::cancel_quit(cx);
                    }
                    v.restore_focus(w, cx);
                }
            });
        })
        .detach();
    }

    fn finish_close(
        &mut self,
        target: Option<PendingClose>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = target else {
            if cx.global::<crate::LocalApp>().quitting {
                crate::quit(cx);
            } else {
                window.remove_window();
            }
            return;
        };
        if self.connected
            && self
                .layout
                .as_ref()
                .is_some_and(|layout| target.valid(layout))
        {
            self.navigate(target.request(false), window, cx);
        } else {
            self.message = "The tab or session changed. Close canceled.".into();
            self.restore_focus(window, cx);
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        settings::Startup,
        workspace::{
            Builtin, WorkspaceView,
            connection::{Connection, Update},
        },
    };
    use gpui_kit::{AppContext, TestAppContext, base::Root, test::TestWindowExt};
    use tuty_extension::Intent;
    use tuty_protocol::{
        Extension, Layout, SurfaceId, SurfaceInfo, Tab, TabId, Tree, Workspace, WorkspaceId,
    };

    #[gpui_kit::test]
    fn editor_commands_recheck_availability_and_cancel_keeps_the_tab(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.bind_keys([gpui_kit::KeyBinding::new("cmd-q", crate::Quit, None)]);
        });
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("notes.txt");
        std::fs::write(&file, "original").unwrap();
        let (connection, requests) = Connection::for_test();
        let workspace = WorkspaceId::new();
        let tab = TabId::new();
        let id = SurfaceId::new();
        let mut layout = Layout {
            tree: Tree {
                active: Some(workspace),
                workspaces: vec![Workspace {
                    id: workspace,
                    name: "Project".into(),
                    root: root.path().into(),
                    tabs: vec![Tab {
                        id: tab,
                        name: "Editor".into(),
                        automatic_title: true,
                        context: None,
                        left: id,
                        right: None,
                        split_axis: Default::default(),
                        split_hidden: false,
                        focus: id,
                        ratio: 500,
                    }],
                    fullscreen_tools: vec![],
                    active_tab: Some(tab),
                    collapsed: None,
                }],
                ..Tree::default()
            },
            surfaces: vec![SurfaceInfo {
                id,
                directory: root.path().into(),
                session: None,
                pending_messages: None,
                extension: Some(Extension {
                    key: "editor".into(),
                    title: "Editor".into(),
                }),
            }],
            activity: Default::default(),
            activity_revision: 0,
            sidebar_reveal: None,
            undoable_close: None,
            recent_close: None,
            recent_tab: None,
        };
        let terminal = SurfaceId::new();
        let tabs = &mut layout.tree.workspaces[0].tabs;
        tabs.push(Tab {
            id: TabId::new(),
            name: "Shell".into(),
            left: terminal,
            focus: terminal,
            ..tabs[0].clone()
        });
        layout.surfaces.push(SurfaceInfo {
            id: terminal,
            session: Some(tuty_protocol::SessionId::new()),
            extension: None,
            ..layout.surfaces[0].clone()
        });
        let mut host = None;
        let window = cx.add_window(|w, cx| {
            Startup::for_test().install(w, cx);
            let entity =
                cx.new(|cx| WorkspaceView::with_connection(Default::default(), connection, w, cx));
            host = Some(entity.clone());
            Root::new(entity, w, cx)
        });
        let host = host.unwrap();
        cx.update(|cx| {
            let (requests, _) = tokio::sync::mpsc::channel(1);
            cx.set_global(crate::LocalApp {
                project_requests: tokio::sync::watch::channel(None).1,
                path: Default::default(),
                requests,
                windows: [(None, window.into())].into(),
                workspace: Some(host.downgrade()),
                quitting: false,
                service: None,
            });
            cx.on_action(crate::request_quit);
        });

        cx.update_window(window.into(), |_, w, cx| {
            w.activate_window();
            host.update(cx, |v, cx| {
                v.apply(
                    Update {
                        layout: Some(layout.clone()),
                        connected: Some(true),
                        ..Update::default()
                    },
                    w,
                    cx,
                );
                v.extensions[&id]
                    .content
                    .handle(Intent::Open(file.clone().into()), w, cx);
            });
            w.render_frame(cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(window.into(), |_, w, cx| {
            w.render_frame(cx);
            host.update(cx, |v, cx| {
                assert!(!v.extensions[&id].content.available("save", cx));
                v.extension_command(id, "save", w, cx);
                assert!(v.message.contains("no longer available"));
            });
            w.input("changed", cx);
        })
        .unwrap();
        cx.run_until_parked();
        for command in [Some(Builtin::CloseTab), Some(Builtin::CloseProject), None] {
            cx.update_window(window.into(), |_, w, cx| {
                host.update(cx, |v, cx| {
                    assert!(v.extensions[&id].content.available("save", cx));
                    if let Some(command) = command {
                        v.perform(command, w, cx);
                    } else {
                        let group = layout.close_workspace(workspace).unwrap().targets;
                        v.close_with_extensions(Some(super::PendingClose::Selected(group)), w, cx);
                    }
                });
            })
            .unwrap();
            cx.run_until_parked();
            assert!(cx.has_pending_prompt());
            cx.simulate_prompt_answer("Cancel");
            cx.run_until_parked();
            assert!(requests.try_recv().is_err());
            assert_eq!(std::fs::read_to_string(&file).unwrap(), "original");
        }
        cx.update_window(window.into(), |_, w, cx| {
            crate::settings::show(Some(host.downgrade()), w, cx);
            w.render_frame(cx);
            w.press("cmd-q", cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert!(
            cx.has_pending_prompt(),
            "Quit from Settings should ask about edits"
        );
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        cx.update_window(window.into(), |_, w, cx| {
            use gpui_kit::component::WindowExt;
            w.close_dialog(cx);
            host.update(cx, |v, cx| {
                let mut removed = layout.clone();
                removed.surfaces.clear();
                removed.tree.workspaces[0].tabs.clear();
                removed.tree.workspaces[0].active_tab = None;
                v.apply(
                    Update {
                        layout: Some(removed),
                        ..Update::default()
                    },
                    w,
                    cx,
                );
                assert!(
                    v.needs_confirmation(cx),
                    "Another window cannot discard our edits"
                );
                // The other client can remove the workspace too. A conflict
                // must leave the local text visible and available for copying.
                v.apply(
                    Update {
                        layout: Some(Layout {
                            tree: Tree::default(),
                            surfaces: vec![],
                            ..layout.clone()
                        }),
                        ..Update::default()
                    },
                    w,
                    cx,
                );
            });
            std::fs::write(&file, "edited elsewhere").unwrap();
            w.render_frame(cx);
            assert!(w.try_find("recover-view").is_none());
            w.click("inspect-view", cx);
            w.render_frame(cx);
            w.click("review-view", cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer("Save");
        cx.run_until_parked();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "edited elsewhere");
        cx.update_window(window.into(), |_, w, cx| {
            w.render_frame(cx);
            use gpui_kit::component::WindowExt;
            assert!(
                w.try_find("project-editor").is_some(),
                "the local draft is inaccessible"
            );
            assert!(
                w.find("editor-error")
                    .label()
                    .unwrap()
                    .contains("changed on disk")
            );
            w.press("cmd-a", cx);
            w.press("cmd-c", cx);
            assert_eq!(
                cx.read_from_clipboard()
                    .and_then(|item| item.text())
                    .as_deref(),
                Some("changedoriginal")
            );
            std::fs::write(&file, "original").unwrap();
            host.update(cx, |v, cx| {
                let mut reopened = layout.clone();
                let new_id = SurfaceId::new();
                reopened.surfaces[0].id = new_id;
                let row = &mut reopened.tree.workspaces[0].tabs[0];
                row.left = new_id;
                row.focus = new_id;
                v.apply(
                    Update {
                        layout: Some(reopened),
                        ..Update::default()
                    },
                    w,
                    cx,
                );
                assert!(
                    !w.has_active_dialog(cx),
                    "reattachment dismisses the recovery dialog"
                );
                assert!(v.extensions[&new_id].content.available("save", cx));
                assert!(v.needs_confirmation(cx));
                v.perform(Builtin::CloseTab, w, cx);
            });
        })
        .unwrap();
        cx.run_until_parked();
        cx.simulate_prompt_answer("Save");
        cx.run_until_parked();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "changedoriginal");
        assert!(requests.try_recv().is_ok());
    }
}
