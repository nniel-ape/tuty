//! Native window projection of the server workspace tree.
mod bar;
#[cfg(target_os = "macos")]
mod browser;
mod close;
mod commands;
mod connection;
pub(crate) mod contributions;
mod custom;
mod dashboard;
mod extensions;
pub(crate) use extensions::{
    registered_bar_items, registered_extensions, registered_project_extensions,
};
mod mail;
mod menus;
mod palette;
mod project_settings;
mod rename;
pub(crate) mod scenes;
mod scratch;
mod sidebar;
mod split;
mod switcher;
mod tab_drag;
mod tab_selection;

use crate::{
    CloseWindow, settings,
    settings::extension_bar::BarPosition,
    terminal::{PaneEvent, TerminalView},
};
use commands::Origin;
pub(crate) use commands::{
    Builtin, NewTab, OpenSettings, Reconnect, Terminate, bind, menus, terminal_keys,
};
use connection::{Command, Connection, ShellRestore, Update};
use gpui_kit::{
    assets::IconName,
    component::{Icon, Sizable},
};
use gpui_kit::{base::InteractiveElementExt, component::menu::ContextMenuExt};
use gpui_kit::{
    component::{
        ActiveTheme, Disableable, WindowExt,
        button::{Button, ButtonVariants},
        input::InputState,
    },
    prelude::FluentBuilder,
    *,
};
use menus::MenuFor;
use palette::{Palette, Target};
use rename::Rename;
use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};
use switcher::{History, Switcher};
use tab_drag::TabDrag;
use tokio::sync::Notify;
use tuty_protocol::{
    Launch, Layout, LayoutAction, Placement, Request, SessionId, SplitAxis, SurfaceId, Tab, TabId,
    Workspace, WorkspaceId,
};

actions!(workspace, [OpenPalette]);

pub(super) const TITLE_BAR_HEIGHT: f32 = 32.;
const DIVIDER_WIDTH: f32 = 6.;
const ICON_BUTTON_SIZE: f32 = 22.;
const TOOL_TRANSITION_DURATION: Duration = Duration::from_millis(130);

// Icon-only controls share a stable hit area in the 32 px title bar and
// sidebar. Scaling the entire button would squeeze out labels at large sizes.
fn icon_button(id: impl Into<ElementId>) -> Button {
    Button::new(id).with_size(px(ICON_BUTTON_SIZE)).ghost()
}

#[derive(Clone, Copy)]
enum Divider {
    Sidebar {
        width: f32,
    },
    Scene {
        index: usize,
        ratio: u16,
        axis: SplitAxis,
        span: Pixels,
    },
    Split {
        tab: TabId,
        ratio: u16,
        axis: SplitAxis,
    },
}

impl Divider {
    fn stacked(self) -> bool {
        matches!(
            self,
            Self::Scene {
                axis: SplitAxis::Horizontal,
                ..
            } | Self::Split {
                axis: SplitAxis::Horizontal,
                ..
            }
        )
    }

    fn coordinate(self, position: Point<Pixels>) -> Pixels {
        if self.stacked() {
            position.y
        } else {
            position.x
        }
    }
}

#[derive(Clone, Copy)]
struct DividerDrag {
    divider: Divider,
    start: Pixels,
    current: Pixels,
    double_click: bool,
}

impl DividerDrag {
    fn new(divider: Divider, event: &MouseDownEvent) -> Self {
        Self {
            divider,
            start: divider.coordinate(event.position),
            current: divider.coordinate(event.position),
            double_click: event.click_count == 2,
        }
    }

    fn preview(self, viewport: Pixels, split: Size<Pixels>) -> Divider {
        let delta = self.current - self.start;
        match self.divider {
            Divider::Sidebar { width } => {
                let proposed = width + f32::from(delta);
                let min = f32::from(settings::MIN_SIDEBAR_WIDTH);
                let max_width =
                    (f32::from(viewport) - 200.).clamp(min, f32::from(settings::MAX_SIDEBAR_WIDTH));
                // Leave a gap between the minimum width and snapping shut.
                Divider::Sidebar {
                    width: if proposed < 96. {
                        0.
                    } else {
                        proposed.clamp(min, max_width)
                    },
                }
            }
            Divider::Scene {
                index,
                ratio,
                axis,
                span,
            } => {
                let usable = (span - px(DIVIDER_WIDTH)).max(px(1.));
                let next = (f32::from(ratio) + delta / usable * 1000.)
                    .round()
                    .clamp(100., 900.) as u16;
                Divider::Scene {
                    index,
                    ratio: next,
                    axis,
                    span,
                }
            }
            Divider::Split { tab, ratio, axis } => {
                let span = if self.divider.stacked() {
                    split.height
                } else {
                    split.width
                };
                let usable = (span - px(DIVIDER_WIDTH)).max(px(1.));
                let next = (f32::from(ratio) + delta / usable * 1000.)
                    .round()
                    .clamp(100., 900.);
                Divider::Split {
                    tab,
                    ratio: next as u16,
                    axis,
                }
            }
        }
    }
}

// A close also uses the navigation input guard, but never selects a project
// in place of a Layout. New tabs and tools need the destination uncovered.
#[derive(Clone, Copy, PartialEq, Eq)]
enum NavigationEffect {
    Close,
    Select,
    Uncover(WorkspaceId),
}

struct Navigation {
    id: u64,
    effect: NavigationEffect,
    requested_pane: Option<SurfaceId>,
    requested_source: Option<scenes::Source>,
    show_progress: bool,
    _delay: Task<()>,
}

struct Pane {
    session: SessionId,
    view: Entity<TerminalView>,
    _events: Subscription,
    restore_dismissed: bool,
    visible: bool,
}
pub(super) struct WorkspaceView {
    socket: PathBuf,
    connection: Connection,
    layout: Option<Layout>,
    scenes: scenes::Scenes,
    scene_warning: Option<&'static str>,
    project_navigation: Option<crate::ProjectRequests>,
    scene_selected_at: Instant,
    picker: Option<scenes::Picker>,
    project_reload: Arc<Notify>,
    project_settings: HashMap<WorkspaceId, settings::projects::Loaded>,
    visited_workspaces: HashSet<WorkspaceId>,
    pending_fold: Option<Task<()>>,
    panes: HashMap<SurfaceId, Pane>,
    undo: close::UndoNotice,
    titles: HashMap<SessionId, String>,
    _titles: Option<Task<()>>,
    bar: bar::Bar,
    contributions: contributions::Contributions,
    dashboard: Option<dashboard::Dashboard>,
    waits: dashboard::Waits,
    scratch: scratch::Scratch,
    extensions: HashMap<SurfaceId, extensions::Instance>,
    fullscreen: HashMap<WorkspaceId, extensions::Fullscreen>,
    last_drawn_fullscreen: Option<SurfaceId>,
    tool_return_fade: Option<Instant>,
    pending_intent: Option<extensions::PendingIntent>,
    confirming: bool,
    picking_directory: bool,
    restores: HashMap<SurfaceId, ShellRestore>,
    focus: FocusHandle,
    palette_input: Entity<InputState>,
    palette: Option<Palette>,
    switcher: Option<Switcher>,
    switcher_tab_held: bool,
    switcher_mouse_held: Option<MouseButton>,
    zoomed: Option<SurfaceId>,
    switch_history: History,
    _switcher_keys: Subscription,
    rename: Option<Rename>,
    menu: Option<menus::OpenMenu>,
    viewport: Size<Pixels>,
    tab_selection: tab_selection::TabSelection,
    sidebar_scroll: ScrollHandle,
    connected: bool,
    custom: custom::Commands,
    message: String,
    split_bounds: Rc<Cell<Bounds<Pixels>>>,
    sidebar_hidden: bool,
    drag: Option<DividerDrag>,
    pending_resize: Option<(TabId, u16)>,
    tab_drag: Option<TabDrag>,
    navigation: Option<Navigation>,
    next_navigation: u64,
}
impl WorkspaceView {
    pub fn new(socket: PathBuf, cwd: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let present_project = cx
            .try_global::<scenes::Store>()
            .is_none_or(|store| !store.showing_layout());
        let connection = Connection::start(socket.clone(), cwd, present_project);
        Self::observe_bar_status(window, cx);
        Self::with_connection(socket, connection, window, cx)
    }

    fn with_connection(
        socket: PathBuf,
        connection: Connection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        if settings::installed(cx) {
            settings::observe_workspace_preferences(cx);
        }
        let titles = cx
            .try_global::<crate::Terminals>()
            .map(|t| t.0.clone())
            .map(|terminals| {
                cx.spawn(async move |view, cx| {
                    let mut changes = terminals.subscribe();
                    loop {
                        let source = terminals.clone();
                        let titles = cx
                            .background_executor()
                            .spawn(async move { source.titles() })
                            .await;
                        if view
                            .update(cx, |v, cx| {
                                if v.titles != titles {
                                    v.titles = titles;
                                    cx.notify();
                                }
                            })
                            .is_err()
                        {
                            break;
                        }
                        if changes.changed().await.is_err() {
                            break;
                        }
                    }
                })
            });
        let project_reload = Arc::new(Notify::new());
        Self::watch_projects(project_reload.clone(), window, cx);
        let updates = connection.update.clone();
        cx.spawn_in(window, async move |view, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(32))
                    .await;
                let next =
                    std::mem::take(&mut *updates.lock().unwrap_or_else(|error| error.into_inner()));
                if view
                    .update_in(cx, |view, window, cx| view.apply(next, window, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let palette_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Commands, tabs, workspaces"));
        cx.observe(&palette_input, |view, _, cx| {
            if let Some(palette) = view.palette.as_mut() {
                let query = view.palette_input.read(cx).value();
                if palette.query != query {
                    palette.query = query;
                    view.select_first(cx);
                    cx.notify();
                }
            }
        })
        .detach();
        cx.observe_window_bounds(window, |view, window, cx| {
            if view.viewport != window.viewport_size() {
                view.close_overflow_for_resize(window, cx);
            }
        })
        .detach();
        cx.observe_window_activation(window, |view, window, cx| {
            if !window.is_window_active() {
                view.dismiss_switcher(window, cx);
            }
        })
        .detach();
        let switcher_keys = Self::intercept_switcher_keys(window, cx);
        let host = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            host.update(cx, |view, cx| {
                if !view.needs_confirmation(cx) {
                    return true;
                }
                view.close_with_extensions(None, window, cx);
                false
            })
            .unwrap_or(true)
        });
        Self {
            socket,
            connection,
            layout: None,
            scenes: scenes::Scenes::restore(cx),
            scene_warning: scenes::Store::warning(cx),
            project_navigation: cx
                .try_global::<crate::LocalApp>()
                .map(|app| app.project_requests.clone()),
            scene_selected_at: Instant::now(),
            picker: None,
            project_reload,
            project_settings: HashMap::new(),
            visited_workspaces: HashSet::new(),
            pending_fold: None,
            panes: HashMap::new(),
            undo: Default::default(),
            titles: HashMap::new(),
            _titles: titles,
            bar: bar::Bar::default(),
            contributions: contributions::Contributions::default(),
            dashboard: None,
            waits: dashboard::Waits::default(),
            scratch: scratch::Scratch::default(),
            extensions: HashMap::new(),
            fullscreen: HashMap::new(),
            last_drawn_fullscreen: None,
            tool_return_fade: None,
            pending_intent: None,
            confirming: false,
            picking_directory: false,
            restores: HashMap::new(),
            focus,
            palette_input,
            palette: None,
            switcher: None,
            switcher_tab_held: false,
            switcher_mouse_held: None,
            zoomed: None,
            switch_history: History::default(),
            _switcher_keys: switcher_keys,
            rename: None,
            menu: None,
            viewport: window.viewport_size(),
            tab_selection: Default::default(),
            sidebar_scroll: ScrollHandle::new(),
            connected: false,
            custom: custom::Commands::default(),
            message: "Connecting…".into(),
            split_bounds: Rc::new(Cell::new(Bounds::default())),
            sidebar_hidden: false,
            drag: None,
            pending_resize: None,
            tab_drag: None,
            navigation: None,
            next_navigation: 0,
        }
    }

    fn send(&mut self, command: Command, cx: &mut Context<Self>) {
        if let Err(error) = self.connection.send(command) {
            self.pending_resize = None;
            self.message = error.to_string();
            cx.notify();
        }
    }
    fn request(&mut self, request: Request, cx: &mut Context<Self>) {
        self.send(
            Command::Request {
                request,
                navigation: None,
            },
            cx,
        );
    }
    fn action(&mut self, action: LayoutAction, cx: &mut Context<Self>) {
        self.request(Request::Layout(action), cx);
    }
    fn navigate(&mut self, request: Request, window: &mut Window, cx: &mut Context<Self>) {
        self.pending_fold = None;
        let requested_pane = match &request {
            Request::Layout(LayoutAction::Focus { surface }) => Some(*surface),
            _ => None,
        };
        self.dismiss_dashboard(cx);
        self.bar.popover = None;
        self.next_navigation += 1;
        let id = self.next_navigation;
        let progress_delay = if matches!(
            request,
            Request::CloseRestorableTab {
                confirmed: false,
                ..
            } | Request::CloseSelectedTabs {
                confirmed: false,
                ..
            } | Request::CloseWorkspace {
                confirmed: false,
                ..
            }
        ) {
            // The server may be waiting for a shell prompt to finish repainting.
            Duration::from_millis(450)
        } else {
            Duration::from_millis(180)
        };
        let effect = match &request {
            Request::CloseRestorableTab { .. }
            | Request::CloseSelectedTabs { .. }
            | Request::CloseWorkspace { .. } => NavigationEffect::Close,
            Request::NewTerminalTab { workspace }
            | Request::Layout(LayoutAction::OpenExtension { workspace, .. }) => {
                NavigationEffect::Uncover(*workspace)
            }
            _ => NavigationEffect::Select,
        };
        let dismiss_tool = match &request {
            Request::Layout(
                LayoutAction::ActivateTab { workspace, .. }
                | LayoutAction::PromoteScratch { workspace, .. },
            ) => Some(*workspace),
            Request::Layout(LayoutAction::Focus { surface }) => {
                self.layout.as_ref().and_then(|l| {
                    l.tree
                        .workspaces
                        .iter()
                        .find(|w| w.tabs().any(|t| t.surfaces().any(|id| id == *surface)))
                        .map(|w| w.id)
                })
            }
            Request::Launch(launch) => Some(launch.workspace),
            Request::NewTerminalTab { workspace } => Some(*workspace),
            _ => None,
        };
        let command = Command::Request {
            request,
            navigation: Some(id),
        };
        match self.connection.send(command) {
            Ok(()) => {
                if let Some(workspace) = dismiss_tool {
                    self.fullscreen.remove(&workspace);
                }
                // Guard the previous PTY immediately. Typical local changes take
                // a frame or two and do not need a visible busy state.
                self.focus.focus(window, cx);
                let delay = cx.spawn(async move |view, cx| {
                    cx.background_executor().timer(progress_delay).await;
                    let _ = view.update(cx, |view, cx| {
                        if let Some(pending) = view.navigation.as_mut().filter(|n| n.id == id) {
                            pending.show_progress = true;
                            cx.notify();
                        }
                    });
                });
                self.navigation = Some(Navigation {
                    id,
                    effect,
                    requested_pane,
                    requested_source: None,
                    show_progress: false,
                    _delay: delay,
                });
            }
            Err(error) => {
                self.message = error.to_string();
                self.restore_focus(window, cx);
            }
        }
        cx.notify();
    }

    fn active(&self) -> Option<&Workspace> {
        let layout = self.layout.as_ref()?;
        if let Some(source) = self.scenes.current().and_then(|scene| scene.focus) {
            return Some(source.resolve(layout)?.0);
        }
        layout.tree.active_workspace()
    }

    fn apply(&mut self, update: Update, window: &mut Window, cx: &mut Context<Self>) {
        if update.layout.is_some() || update.message.is_some() || update.connected == Some(false) {
            self.pending_resize = None;
        }
        let warning = scenes::Store::warning(cx);
        if self.scene_warning != warning {
            self.scene_warning = warning;
            cx.notify();
        }
        let external = self.take_project_navigation(update.layout.as_ref());
        let completed = self
            .navigation
            .as_ref()
            .is_some_and(|n| Some(n.id) == update.navigation);
        let navigation = if completed {
            self.navigation.take()
        } else {
            None
        };
        let requested_pane = navigation.as_ref().and_then(|n| n.requested_pane);
        let selection = navigation
            .as_ref()
            .map(|n| n.effect)
            .filter(|effect| *effect != NavigationEffect::Close);
        let changed = completed
            || external.is_some()
            || update.layout.is_some()
            || update.connected.is_some()
            || update.message.is_some()
            || update.restores.is_some()
            || update.commands.is_some();
        if let Some(connected) = update.connected {
            self.connected = connected;
            if !connected {
                self.tab_selection.clear();
                self.dismiss_switcher(window, cx);
                self.waits = dashboard::Waits::default();
            }
        }
        let navigation_failed = update
            .message
            .as_ref()
            .is_some_and(|message| !message.is_empty());
        if let Some(message) = update.message {
            self.message = message;
        }
        if let Some(restores) = update.restores {
            self.restores = restores;
        }
        if let Some(commands) = update.commands {
            self.configure(commands, cx);
        }
        // The layout can reach the window just before its navigation completion.
        let layout = update.layout.or_else(|| {
            if external.is_none()
                && (navigation_failed
                    || !(requested_pane.is_some()
                        || selection.is_some() && self.scenes.active.is_some()))
            {
                return None;
            }
            self.layout.clone()
        });
        if let Some(layout) = layout {
            let previous = self.presented_focus();
            let previous_origin = self.origin();
            // The helper may have exited or been replaced while Open Original was in flight.
            let changed_target = navigation
                .as_ref()
                .and_then(|n| n.requested_source)
                .is_some_and(|s| {
                    s.resolve(&layout).is_none()
                        || layout.tree.active_workspace().and_then(Workspace::focused)
                            != Some(s.surface)
                });
            if changed_target {
                self.message = "The original terminal is no longer available.".into()
            }
            if (external.is_some()
                || (selection.is_some()
                    && !changed_target
                    && !navigation_failed
                    && update.confirm_close.is_none()))
                && self.scenes.active.take().is_some()
            {
                self.scenes.save(cx);
                self.send(Command::PresentProject(true), cx);
                if let Some(NavigationEffect::Uncover(workspace)) = selection
                    && layout.tree.active == Some(workspace)
                {
                    // Scratch was detached while displaying this Layout. Clear only
                    // the confirmed destination's saved visibility, leaving its PTY alive.
                    self.clear_scratch_visibility(&layout, cx);
                }
            }
            if self.active().map(|item| item.id) != layout.tree.active {
                self.bar.popover = None;
            }
            self.fullscreen.retain(|id, view| {
                layout
                    .tree
                    .workspace(*id)
                    .is_some_and(|workspace| workspace.fullscreen_tools.contains(&view.surface))
            });
            // Only a confirmed pane jump should uncover the destination.
            // Switching workspaces alone preserves each Scratch overlay.
            if !navigation_failed
                && !changed_target
                && let Some(surface) = requested_pane.or_else(|| external.and_then(|t| t.surface))
                && let Some(workspace) = layout.tree.active_workspace()
                && workspace.focused() == Some(surface)
            {
                self.fullscreen.remove(&workspace.id);
                self.clear_scratch_visibility(&layout, cx);
            }
            self.sync_undo_notice(&layout, cx);
            self.update_extensions(&layout, &update.closed_here, window, cx);
            self.sync_scratch(&layout, window, cx);
            let mut needs_focus = self.sync_panes(&layout, window, cx);
            self.visited_workspaces
                .retain(|id| layout.tree.workspace(*id).is_some());

            let sidebar_reveal = layout.sidebar_reveal.filter(|reveal| {
                layout.tree.active == Some(reveal.workspace)
                    && self
                        .layout
                        .as_ref()
                        .is_some_and(|previous| previous.sidebar_reveal != Some(*reveal))
            });
            self.switch_history.observe(&layout.tree, &self.scenes);
            if layout.tree.workspaces.iter().any(|workspace| {
                self.layout
                    .as_ref()
                    .is_none_or(|previous| previous.tree.workspace(workspace.id).is_none())
            }) {
                self.project_reload.notify_one();
            }
            self.waits.observe(&layout);
            if let Some(dashboard) = &mut self.dashboard {
                dashboard.reconcile(&layout);
            }
            self.layout = Some(layout);
            if previous_origin.workspace != self.origin().workspace
                && self.bar_is_editing_for(previous_origin.workspace)
            {
                self.finish_bar_edit(window, cx);
            }
            self.revalidate_bar_popover();
            self.sync_extension_preferences(window, cx);
            self.sync_contributions(cx);
            let current = self.origin();
            if current.session != previous_origin.session
                && let Some(id) = current.session
            {
                self.clear_agent(id, settings::agents::Clear::Visit, cx);
            }
            self.reconcile_switcher(window, cx);
            if previous_origin.workspace != current.workspace || previous_origin.tab != current.tab
            {
                if let Some(id) = current.workspace {
                    self.visited_workspaces.insert(id);
                }
                self.drag = None;
                self.reveal_active();
            }
            self.reconcile_selection();
            if let Some(reveal) = sidebar_reveal {
                self.reveal(Origin::workspace(reveal.workspace));
            }
            if self
                .menu
                .as_ref()
                .is_some_and(|menu| previous_origin != current || !self.is_live(menu.target))
            {
                self.dismiss_menu(cx);
                needs_focus = true;
            }
            if self
                .rename
                .as_ref()
                .is_some_and(|edit| !self.is_live(edit.target))
            {
                self.finish_rename(false, cx);
                needs_focus = true;
            }
            let focus_changed =
                external.is_some() || needs_focus || previous != self.presented_focus();
            if focus_changed {
                self.bar.popover = None;
            }
            if self.palette.is_none()
                && self.switcher.is_none()
                && self.rename.is_none()
                && !settings::is_open(window, cx)
                && self.navigation.is_none()
                && !window.has_active_dialog(cx)
                && focus_changed
            {
                self.restore_focus(window, cx);
            }
        }
        if completed
            && self.palette.is_none()
            && self.switcher.is_none()
            && self.rename.is_none()
            && !settings::is_open(window, cx)
        {
            self.restore_focus(window, cx);
        }
        if completed {
            self.finish_scratch_open();
            if navigation_failed {
                self.pending_intent = None;
            } else {
                self.deliver_intent(update.navigation, window, cx);
            }
        }
        if let Some((target, busy)) = update.confirm_close {
            self.confirm_close(target, &busy, window, cx);
        }
        if changed {
            cx.notify();
        }
    }

    fn sync_panes(&mut self, layout: &Layout, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let visible = layout
            .tree
            .active_workspace()
            .filter(|workspace| !self.fullscreen.contains_key(&workspace.id))
            .and_then(Workspace::visible_tab);
        let (shown, focus) = if let Some(scene) = self.scenes.current() {
            (
                scene
                    .sources()
                    .into_iter()
                    .filter(|s| s.resolve(layout).is_some())
                    .map(|s| s.surface)
                    .collect::<Vec<_>>(),
                scene.focus.map(|s| s.surface),
            )
        } else {
            (
                visible
                    .into_iter()
                    .flat_map(Tab::visible_surfaces)
                    .collect(),
                visible.map(|t| t.focus),
            )
        };
        self.panes.retain(|id, pane| {
            layout
                .surface(*id)
                .is_some_and(|surface| surface.session == Some(pane.session))
        });
        for (&id, pane) in &mut self.panes {
            let shown = shown.contains(&id);
            if pane.visible != shown {
                pane.visible = shown;
                pane.view.update(cx, |view, cx| view.visibility(shown, cx));
            }
        }
        let mut needs_focus = false;
        for id in shown {
            if !self.panes.contains_key(&id)
                && let Some(session) = layout.surface(id).and_then(|surface| surface.session)
            {
                let pane = self.make_pane(id, session, window, cx);
                self.panes.insert(id, pane);
                needs_focus |= focus == Some(id);
            }
        }

        needs_focus
    }
    fn make_pane(
        &self,
        id: SurfaceId,
        session: SessionId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Pane {
        let pane = cx.new(|cx| {
            let mut view = TerminalView::pane(self.socket.clone(), session, window, cx);
            view.hold_geometry(self.dashboard.is_some(), cx);
            view
        });
        let events = cx.subscribe_in(
            &pane,
            window,
            move |view, pane, event, window, cx| match event {
                PaneEvent::Activated
                    if view
                        .panes
                        .get(&id)
                        .is_some_and(|p| p.visible && &p.view == pane)
                        && view.navigation.is_none() =>
                {
                    if view.scenes.active.is_some() {
                        view.focus_slot(
                            scenes::Source {
                                surface: id,
                                session,
                            },
                            cx,
                        );
                    } else {
                        view.action(LayoutAction::Focus { surface: id }, cx);
                    }
                }
                PaneEvent::Open(location) => {
                    let workspace = if view.scenes.active.is_some() {
                        view.layout
                            .as_ref()
                            .and_then(|l| {
                                scenes::Source {
                                    surface: id,
                                    session,
                                }
                                .resolve(l)
                            })
                            .map(|(w, _)| w)
                    } else {
                        view.active()
                    };
                    if let Some(workspace) = workspace
                        && (view.scratch.pane(id).is_some_and(|p| &p.view == pane)
                            || view
                                .panes
                                .get(&id)
                                .is_some_and(|p| p.visible && &p.view == pane))
                        && let Some(info) = view.layout.as_ref().and_then(|l| l.surface(id))
                    {
                        let mut link = location.clone();
                        link.location
                            .directory
                            .get_or_insert_with(|| info.directory.clone());
                        #[cfg(target_os = "macos")]
                        if link.is_html() || link.is_markdown() {
                            browser::open(link, workspace.id, workspace.root.clone(), window, cx);
                            return;
                        }
                        view.open_extension::<tuty_editor::Editor>(
                            workspace.id,
                            Some(tuty_extension::Intent::Open(link.location)),
                            window,
                            cx,
                        );
                    }
                }
                PaneEvent::Activated => {}
                PaneEvent::Typed => view.clear_agent(session, settings::agents::Clear::Typing, cx),
                PaneEvent::StateChanged => {
                    // A final frame replaces a layout terminal with a placeholder.
                    // Keep shortcuts on the workspace without focusing any sibling.
                    if view.scenes.active.is_some()
                        && pane.read(cx).exited()
                        && pane.focus_handle(cx).is_focused(window)
                    {
                        view.focus.focus(window, cx);
                    }
                    cx.notify()
                }
            },
        );
        Pane {
            session,
            view: pane,
            _events: events,
            restore_dismissed: false,
            visible: true,
        }
    }

    fn presented_focus(&self) -> Option<SurfaceId> {
        if self.dashboard.is_some() {
            return None;
        }
        if let Some(scene) = self.scenes.current() {
            let source = scene.focus?;
            source.resolve(self.layout.as_ref()?)?;
            return Some(source.surface);
        }
        self.scratch
            .surface()
            .or_else(|| self.fullscreen_surface())
            .or_else(|| self.active().and_then(Workspace::focused))
    }

    pub(super) fn restore_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(picker) = &self.picker {
            cx.focus_view(&picker.search, window);
            return;
        }
        if self.dashboard_focus(window, cx) {
            return;
        }
        if self.switcher.is_none()
            && self.navigation.is_none()
            && let Some(id) = self.presented_focus()
        {
            if let Some(pane) = self.scratch.pane(id) {
                cx.focus_view(&pane.view, window);
                return;
            }
            if let Some(instance) = self.extensions.get(&id) {
                instance.focus(window, cx);
                return;
            }
            if let Some(pane) = self.panes.get(&id)
                && pane.visible
                && (self.scenes.active.is_none() || !pane.view.read(cx).exited())
            {
                cx.focus_view(&pane.view, window);
                return;
            }
        }
        self.focus.focus(window, cx);
    }

    pub(super) fn prepare_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.picker = None;
        self.dismiss_menu(cx);
        self.finish_rename(true, cx);
        let switcher_open = self.switcher.take().is_some();
        if self.palette.take().is_some() || switcher_open {
            cx.notify();
        }
        self.focus.focus(window, cx);
    }

    fn pick_directory(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.picking_directory = true;
        cx.notify();
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Open Workspace".into()),
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = paths.await;
            let _ = view.update_in(cx, |view, window, cx| {
                view.picking_directory = false;
                cx.notify();
                match result {
                    Ok(Ok(Some(paths))) => {
                        if let Some(root) = paths.into_iter().next() {
                            view.navigate(
                                Request::Layout(LayoutAction::CreateWorkspace { root, name: None }),
                                window,
                                cx,
                            );
                            return;
                        }
                    }
                    Ok(Ok(None)) => {}
                    _ => view.message = "Could not choose a workspace folder.".into(),
                }
                view.restore_focus(window, cx);
            });
        })
        .detach();
    }

    fn launch_in(
        &mut self,
        workspace: WorkspaceId,
        placement: Placement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.navigate(
            Request::Launch(Launch {
                cwd: None,
                workspace,
                placement,
                name: None,
                program: None,
                args: Vec::new(),
            }),
            window,
            cx,
        );
    }

    fn target(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        let origin = self.palette.take().map(|palette| palette.origin);
        match target {
            Target::Builtin(command) => {
                if origin.is_some_and(|origin| origin != self.origin()) {
                    self.message = "The active pane changed while the palette was open".into();
                    self.restore_focus(window, cx);
                } else {
                    self.restore_focus(window, cx);
                    self.perform(command, window, cx);
                }
            }
            Target::Mailbox { command, session } => self.open_mail(command, session, window, cx),
            Target::Extension { surface, id } => self.extension_command(surface, id, window, cx),
            Target::Contribution { key, id } => {
                self.restore_focus(window, cx);
                if let Some(origin) = origin {
                    self.invoke_contribution(key, id, origin, window, cx);
                }
            }
            Target::Navigate(action) => self.navigate(Request::Layout(action), window, cx),
            Target::User { workspace, id } => self.user_command(workspace, id, window, cx),
        }
        cx.notify();
    }

    fn divider_preview(&self) -> Option<Divider> {
        self.drag
            .map(|drag| drag.preview(self.viewport.width, self.split_bounds.get().size))
    }

    fn resize_split(&mut self, tab: TabId, ratio: u16, cx: &mut Context<Self>) {
        // Keep the divider under the pointer until the server returns the
        // authoritative layout. Dropping the drag preview early resizes both
        // PTYs back to their old size for a frame.
        self.pending_resize = Some((tab, ratio));
        self.action(LayoutAction::Resize { tab, ratio }, cx);
        cx.notify();
    }

    fn finish_drag(&mut self, event: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut drag) = self.drag.take() else {
            return;
        };
        drag.current = drag.divider.coordinate(event.position);
        match drag.preview(self.viewport.width, self.split_bounds.get().size) {
            Divider::Sidebar { width } => {
                if width == 0. {
                    self.sidebar_hidden = true;
                } else if let Divider::Sidebar { width: start } = drag.divider
                    && (drag.current - drag.start).abs() > px(2.)
                    && width.round() != start.round()
                {
                    settings::set_sidebar_width(width.round() as u16, cx);
                }
                self.restore_focus(window, cx);
            }
            Divider::Scene { index, ratio, .. } => {
                let reset = drag.double_click && (drag.current - drag.start).abs() <= px(2.);
                self.resize_scene(index, if reset { 500 } else { ratio }, cx);
            }
            Divider::Split { tab, ratio, .. } => {
                // Only a split has a double-click action. A second press can
                // still start a drag, so wait for release before balancing.
                let reset = drag.double_click && (drag.current - drag.start).abs() <= px(2.);
                let next = if reset { 500 } else { ratio };
                if !matches!(drag.divider, Divider::Split {ratio, ..} if ratio == next) {
                    self.resize_split(tab, next, cx);
                }
            }
        }
        cx.notify();
    }
}

impl WorkspaceView {
    fn pane(
        &self,
        id: SurfaceId,
        focused: bool,
        split: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let view = self.panes.get(&id);
        let target = Origin {
            surface: Some(id),
            session: view.map(|p| p.session),
            ..self.origin()
        };
        let surface = self.layout.as_ref().and_then(|layout| layout.surface(id));
        let native = surface.and_then(|s| s.extension.as_ref());
        let theme = cx.theme();
        let restore_error = match self.restores.get(&id) {
            Some(ShellRestore::Failed(error)) => Some(error),
            _ => None,
        };
        let exited = view.filter(|pane| pane.view.read(cx).exited());
        let restored = matches!(self.restores.get(&id), Some(ShellRestore::Replaced(session))
            if view.is_some_and(|pane| pane.session == *session && !pane.restore_dismissed && exited.is_none()));
        let empty = div()
            .flex_1()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_3()
            .child(div().text_sm().text_color(theme.muted_foreground).child(
                surface.map_or_else(String::new, |surface| {
                    surface.directory.display().to_string()
                }),
            ))
            .children(restore_error.map(|error| div().px_3().text_sm().child(error.clone())))
            .children((restore_error.is_some() && self.connected).then(|| {
                Button::new(format!("restore-{id}"))
                    .label("Retry shell")
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.navigate(Request::Restore { surface: id }, window, cx)
                    }))
            }));
        div()
            .id(format!("pane-{id}"))
            .test_support()
            .role(Role::Group)
            .aria_label(if native.is_some() {
                if focused {
                    "Focused extension pane"
                } else {
                    "Extension pane"
                }
            } else if focused {
                "Focused terminal pane"
            } else {
                "Terminal pane"
            })
            .size_full()
            .min_w_0()
            .min_h_0()
            .relative()
            .flex()
            .flex_col()
            .overflow_hidden()
            .children(restored.then(|| {
                self.notice(
                    format!("restored-{id}"),
                    "New shell started with a new session ID.".into(),
                    false,
                    cx,
                )
                .child(
                    self.hint(format!("hint-dismiss-{id}"), "Dismiss").child(
                        Button::new(format!("dismiss-restore-{id}"))
                            .small()
                            .ghost()
                            .icon(IconName::X)
                            .accessibility_label("Dismiss shell notice")
                            .on_click(cx.listener(move |view, _, _, cx| {
                                if let Some(pane) = view.panes.get_mut(&id)
                                    && Some(pane.session) == target.session
                                {
                                    pane.restore_dismissed = true;
                                    cx.notify();
                                }
                            })),
                    ),
                )
            }))
            .children(exited.map(|pane| {
                self.notice(format!("exit-{id}"), pane.view.read(cx).status(), false, cx)
                    .child(
                        self.hint(
                            format!("hint-restart-{id}"),
                            "Start a new shell in the saved folder",
                        )
                        .child(
                            Button::new(format!("restart-{id}"))
                                .small()
                                .outline()
                                .icon(IconName::RefreshCw)
                                .when(!split || self.viewport.width > px(740.), |b| {
                                    b.label("Restart shell")
                                })
                                .accessibility_label("Restart shell")
                                .disabled(!self.available_at(Builtin::RestartShell, target, cx))
                                .on_click(cx.listener(move |view, _, w, cx| {
                                    view.perform_at(Builtin::RestartShell, target, w, cx)
                                })),
                        ),
                    )
            }))
            .children(view.map(|pane| {
                div()
                    .id(format!("pane-content-{id}"))
                    .flex_1()
                    .min_h_0()
                    .child(pane.view.clone())
                    .context_menu(self.menu_for(MenuFor::Pane, target, cx))
                    .occlude(true)
            }))
            .children(native.map(|info| {
                div()
                    .flex_1()
                    .min_h_0()
                    .size_full()
                    .overflow_hidden()
                    .capture_any_mouse_down(cx.listener(move |v, event: &MouseDownEvent, w, cx| {
                        if event.button == MouseButton::Left
                            && !focused
                            && v.navigation.is_none()
                            && let Some(instance) = v.extensions.get(&id)
                        {
                            instance.focus(w, cx);
                            v.action(LayoutAction::Focus { surface: id }, cx);
                        }
                    }))
                    .child(
                        self.hint(format!("move-tool-{id}"), "Show Fullscreen")
                            .child(
                                Button::new(format!("fullscreen-tool-{id}"))
                                    .small()
                                    .ghost()
                                    .icon(IconName::Maximize)
                                    .accessibility_label("Show Fullscreen")
                                    .on_click(cx.listener(move |view, _, window, cx| {
                                        view.perform_at(
                                            Builtin::MoveToolToFullscreen,
                                            target,
                                            window,
                                            cx,
                                        );
                                    })),
                            ),
                    )
                    .child(match self.extensions.get(&id) {
                        Some(instance) => instance.view().into_any_element(),
                        None => div()
                            .p_3()
                            .child(format!("Unavailable extension · {}", info.title))
                            .into_any_element(),
                    })
            }))
            .children((view.is_none() && native.is_none()).then_some(empty))
            .children((!focused && split).then(|| {
                div().absolute().inset_0().bg(black()
                    .opacity(f32::from(settings::current(cx).appearance.inactive_mute) / 100.))
            }))
    }

    fn notice(&self, id: impl Into<ElementId>, message: String, error: bool, cx: &App) -> Div {
        let theme = cx.theme();
        div()
            .flex()
            .items_center()
            .flex_shrink_0()
            .gap_2()
            .pl_2()
            .pr_1()
            .py_1()
            .border_b_1()
            .border_color(theme.border)
            .bg(theme.sidebar)
            .text_sm()
            .child(
                Icon::new(if error {
                    IconName::TriangleAlert
                } else {
                    IconName::Info
                })
                .small()
                .text_color(if error {
                    theme.danger
                } else {
                    theme.muted_foreground
                }),
            )
            .child(
                self.hint(id, message.clone())
                    .test_support()
                    .role(Role::Status)
                    .aria_label(message.clone())
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .child(message),
            )
    }

    fn empty_area(
        &self,
        workspace: Option<&Workspace>,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let (id, command, label, title, description) = match workspace {
            Some(_) => (
                "empty-terminal",
                Builtin::NewTab,
                "New Terminal Tab",
                "No open tabs",
                "Open a terminal to start a shell in this workspace.",
            ),
            None => (
                "open-first-project",
                Builtin::OpenProject,
                "Open Workspace…",
                "Open a workspace",
                "Choose a folder to start a shell there.",
            ),
        };
        div()
            .size_full()
            .p_3()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_2()
            .text_center()
            .child(
                Icon::new(if workspace.is_some() {
                    IconName::SquareTerminal
                } else {
                    IconName::FolderOpen
                })
                .large()
                .text_color(cx.theme().muted_foreground),
            )
            .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(description),
            )
            .child(
                Button::new(id)
                    .label(command.with_shortcut(label, cx))
                    .primary()
                    .disabled(!self.available(command, cx))
                    .on_click(
                        cx.listener(move |view, _, window, cx| view.perform(command, window, cx)),
                    ),
            )
            .children((workspace.is_some()).then(|| {
                Button::new("close-empty")
                    .label(Builtin::CloseProject.with_shortcut("Close Workspace", cx))
                    .ghost()
                    .disabled(!self.available(Builtin::CloseProject, cx))
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.perform(Builtin::CloseProject, window, cx)
                    }))
            }))
    }

    fn terminal_area(&self, workspace: &Workspace, cx: &Context<Self>) -> AnyElement {
        let Some(tab) = workspace.visible_tab() else {
            return self.empty_area(Some(workspace), cx).into_any_element();
        };
        if tab.split_hidden || self.zoomed == Some(tab.focus) {
            return self.pane(tab.focus, true, true, cx).into_any_element();
        }
        let left = self.pane(tab.left, tab.focus == tab.left, tab.right.is_some(), cx);
        let Some(right) = tab.right else {
            return left.into_any_element();
        };
        let tab_id = tab.id;
        let axis = tab.split_axis;
        let stacked = axis == SplitAxis::Horizontal;
        let preview = self.divider_preview();
        let ratio = preview
            .and_then(|divider| match divider {
                Divider::Split {
                    tab,
                    ratio,
                    axis: dragging_axis,
                } if tab == tab_id && dragging_axis == axis => Some(ratio),
                _ => None,
            })
            .or_else(|| {
                self.pending_resize
                    .filter(|(id, _)| *id == tab_id)
                    .map(|(_, ratio)| ratio)
            })
            .unwrap_or(tab.ratio);
        let bounds = self.split_bounds.clone();
        let divider = cx.theme().border;
        div()
            .size_full()
            .min_w_0()
            .min_h_0()
            .flex()
            .when(stacked, |element| element.flex_col())
            .on_children_prepainted(move |children, _, _| {
                if let (Some(first), Some(last)) = (children.first(), children.last()) {
                    bounds.set(Bounds::new(
                        first.origin,
                        size(last.right() - first.left(), last.bottom() - first.top()),
                    ));
                }
            })
            .id("split")
            .child(
                div()
                    .flex_1()
                    .flex_grow(f32::from(ratio))
                    .min_w_0()
                    .flex_shrink_0()
                    .when(stacked, |element| element.w_full().min_h_0())
                    .when(!stacked, |element| element.h_full())
                    .child(left),
            )
            .child(
                self.hint(
                    "split-divider",
                    "Drag to resize. Double-click to balance panes.",
                )
                .test_support()
                .role(Role::Splitter)
                .aria_label("Split divider")
                .flex_shrink_0()
                .flex()
                .when(stacked, |element| {
                    element
                        .w_full()
                        .h(px(DIVIDER_WIDTH))
                        .cursor_row_resize()
                        .items_center()
                })
                .when(!stacked, |element| {
                    element
                        .w(px(DIVIDER_WIDTH))
                        .h_full()
                        .cursor_col_resize()
                        .justify_center()
                })
                .bg(settings::colors(cx).background_hsla())
                .child(
                    div()
                        .when(stacked, |line| line.w_full().h(px(1.)))
                        .when(!stacked, |line| line.w(px(1.)).h_full())
                        .bg(divider),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, event: &MouseDownEvent, _, cx| {
                        view.drag = Some(DividerDrag::new(
                            Divider::Split {
                                tab: tab_id,
                                ratio,
                                axis,
                            },
                            event,
                        ));
                        cx.stop_propagation();
                        cx.notify();
                    }),
                ),
            )
            .child(
                div()
                    .flex_1()
                    .flex_grow(f32::from(1000 - ratio))
                    .min_w_0()
                    .when(stacked, |element| element.w_full().min_h_0())
                    .when(!stacked, |element| element.h_full())
                    .child(self.pane(right, right == tab.focus, true, cx)),
            )
            .into_any_element()
    }

    fn hint(&self, id: impl Into<ElementId>, text: impl Into<SharedString>) -> Stateful<Div> {
        // A pending hover on a row must not cover the menu that replaced it.
        if self.menu.is_some()
            || self.palette.is_some()
            || self.rename.is_some()
            || self.drag.is_some()
        {
            div().id(id)
        } else {
            crate::hint(id, text)
        }
    }

    fn tool(
        &self,
        id: &'static str,
        icon: IconName,
        label: &'static str,
        action: Builtin,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let enabled = self.available(action, cx);
        let hint = if !enabled && !self.connected {
            "Reconnect to use this action".to_owned()
        } else if !enabled && self.active().is_none() {
            "Open a workspace first".to_owned()
        } else if !enabled && matches!(action, Builtin::SplitRight | Builtin::SplitDown) {
            "Open a terminal tab to split it".to_owned()
        } else {
            action.with_shortcut(label, cx)
        };
        let split = self
            .active()
            .and_then(Workspace::visible_tab)
            .filter(|_| action == Builtin::NextPane);
        self.hint(format!("hint-{id}-{label}"), hint)
            .relative()
            .flex_shrink_0()
            .child(
                icon_button(id)
                    .icon(Icon::new(icon))
                    .accessibility_label(label)
                    .disabled(!enabled)
                    .on_click(cx.listener(move |v, _, w, cx| v.perform(action, w, cx))),
            )
            .children(split.map(|tab| {
                let first = tab.focus == tab.left;
                let fill = div().absolute().bg(cx.theme().foreground);
                match tab.split_axis {
                    SplitAxis::Vertical => fill
                        .top(px(5.))
                        .w(px(6.))
                        .h(px(12.))
                        .when(first, |d| d.left(px(5.)).rounded_l(px(1.)))
                        .when(!first, |d| d.right(px(5.)).rounded_r(px(1.))),
                    SplitAxis::Horizontal => fill
                        .left(px(5.))
                        .w(px(12.))
                        .h(px(6.))
                        .when(first, |d| d.top(px(5.)).rounded_t(px(1.)))
                        .when(!first, |d| d.bottom(px(5.)).rounded_b(px(1.))),
                }
            }))
    }

    fn workspace_toolbar(
        &self,
        sidebar: Option<Pixels>,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let prefs = settings::current(cx);
        let opts = &prefs.interface;
        let scene = self.scenes.current();
        // A Layout belongs to the window. Its focused project is only a
        // command target, never a prefix or directory hint for the title.
        let active = self.active().filter(|_| scene.is_none());
        let tab = active.and_then(Workspace::visible_tab);
        let split = tab.is_some_and(|t| t.right.is_some());
        let name = active
            .filter(|_| opts.workspace_name)
            .map(|w| self.effective_workspace_name(w).to_owned());
        let dashboard = self.dashboard.is_some();
        let tool = self
            .fullscreen_surface()
            .and_then(|id| self.extensions.get(&id))
            .filter(|_| !dashboard);
        let session = dashboard
            .then(|| ("Dashboard".into(), None))
            .or_else(|| scene.map(|s| (s.name.clone(), None)))
            .or_else(|| tool.map(|view| (view.title(cx), None)))
            .or_else(|| {
                tab.filter(|_| opts.session_name)
                    .map(|tab| self.toolbar_title(tab, cx))
            });
        let context = tab
            .filter(|_| tool.is_none() && !dashboard)
            .and_then(|tab| tab.context.clone());
        let full = name
            .iter()
            .chain(session.iter().map(|(name, _)| name))
            .chain(context.iter())
            .cloned()
            .collect::<Vec<_>>()
            .join("  /  ");
        let title = if !full.is_empty() {
            let hint = match tab {
                Some(tab) => self.tab_hint(&full, tab, None),
                None => active.map_or(full, |w| w.root.display().to_string()),
            };
            self.hint("title-drag", hint)
        } else {
            div().id("title-drag")
        };
        let theme = cx.theme();
        let viewport = window.viewport_size().width;
        let toggle = tool.is_none()
            && self.sidebar_allowed(window)
            && (opts.sidebar_toggle || sidebar.is_none());
        // When collapsed, leave room only for the traffic lights and the
        // toggle. Full screen has no traffic lights to clear.
        let leading = sidebar.unwrap_or_else(|| {
            let inset = if window.is_fullscreen() {
                px(6.)
            } else {
                px(78.)
            };
            inset + if toggle { px(ICON_BUTTON_SIZE) } else { px(0.) }
        });
        let title_inset = if sidebar.is_some() {
            px(f32::from(prefs.terminal.padding))
        } else {
            px(8.)
        };
        let name = name.filter(|_| {
            session.is_none() || viewport - leading > px(78.) + window.rem_size() * 10.
        });
        let both = name.is_some() && session.is_some();
        let show_context_separator = context.is_some() && (name.is_some() || session.is_some());
        let title = title
            .on_double_click(|_, window, _| window.titlebar_double_click())
            .test_support()
            .role(Role::Group)
            .flex_1()
            .ml(title_inset)
            .h_full()
            .min_w_0()
            .overflow_hidden()
            .flex()
            .items_center()
            .gap(px(6.))
            .text_size((window.rem_size() * 0.875).min(px(20.)))
            .text_color(theme.muted_foreground)
            .window_control_area(WindowControlArea::Drag)
            .children(tool.map(|_| {
                let name = self
                    .fullscreen_return()
                    .map(|(tab, _)| self.tab_title(tab, cx))
                    .unwrap_or_else(|| "Workspace".into());
                Button::new("return-to-workspace")
                    .label(format!("← {name}"))
                    .ghost()
                    .small()
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.perform(Builtin::ReturnFromTool, window, cx)
                    }))
            }))
            .children(name.map(|s| {
                div()
                    .min_w_0()
                    .truncate()
                    .when(both, |d| d.max_w(relative(0.42)))
                    .child(s)
            }))
            .children(both.then(|| div().flex_shrink_0().child("/")))
            .children(session.map(|(s, dimmed)| {
                let label = match dimmed {
                    Some(range) => StyledText::new(s.clone())
                        .with_highlights([(
                            range,
                            HighlightStyle {
                                color: Some(theme.muted_foreground),
                                ..Default::default()
                            },
                        )])
                        .into_any_element(),
                    None => s.clone().into_any_element(),
                };
                div()
                    .id("title-session")
                    .test_support()
                    .role(Role::Group)
                    .aria_label(s)
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.foreground)
                    .child(label)
            }))
            .children(show_context_separator.then(|| div().flex_shrink_0().child("·")))
            .children(context.map(|context| {
                div()
                    .id("tab-context")
                    .test_support()
                    .role(Role::Label)
                    .aria_label(context.clone())
                    .min_w_0()
                    .truncate()
                    .child(context)
            }));
        let left = div()
            .w(leading)
            .h_full()
            .flex_shrink_0()
            .flex()
            .items_center()
            .when(sidebar.is_some(), |d| {
                d.bg(theme.sidebar)
                    .border_r_1()
                    .border_color(theme.sidebar_border)
                    .pr(px(7.))
            })
            .child(
                div()
                    .id("title-drag-leading")
                    .flex_1()
                    .h_full()
                    .window_control_area(WindowControlArea::Drag)
                    .on_double_click(|_, window, _| window.titlebar_double_click()),
            )
            .children(toggle.then(|| {
                let label = if sidebar.is_some() {
                    "Hide Sidebar"
                } else {
                    "Show Sidebar"
                };
                self.tool(
                    "toggle-sidebar",
                    IconName::PanelLeft,
                    label,
                    Builtin::ToggleSidebar,
                    cx,
                )
            }));
        use settings::TitleAction;
        let mut controls = Vec::new();
        let mut add = |id, label, icon, command| {
            controls.push(bar::TitleControl {
                id,
                label,
                icon,
                command,
            })
        };
        for action in opts.title_actions() {
            match action {
                TitleAction::Dashboard if opts.dashboard_button => add(
                    "toggle-dashboard",
                    "Dashboard",
                    IconName::LayoutGrid,
                    Builtin::Dashboard,
                ),
                TitleAction::Scratch if opts.scratch_button && scene.is_none() => add(
                    "toggle-scratch",
                    "Scratch Terminal",
                    IconName::SquareTerminal,
                    Builtin::ToggleScratch,
                ),
                TitleAction::Split if opts.split && scene.is_none() => {
                    if let Some(tab) = tab.filter(|_| split) {
                        add(
                            "switch-pane",
                            split::switch_label(tab),
                            split::icon(tab),
                            Builtin::NextPane,
                        );
                    } else {
                        add(
                            "split-right",
                            "Split Right",
                            IconName::Columns2,
                            Builtin::SplitRight,
                        );
                        add(
                            "split-down",
                            "Split Down",
                            IconName::Rows2,
                            Builtin::SplitDown,
                        );
                    }
                }
                TitleAction::ToolActions if opts.tool_buttons && tool.is_some() => {
                    add(
                        "tool-as-tab",
                        "Move to Tab",
                        Builtin::MoveToolToTab.icon(),
                        Builtin::MoveToolToTab,
                    );
                    if tab.is_some_and(|tab| tab.right.is_none()) {
                        add(
                            "tool-as-split",
                            "Move to Split",
                            Builtin::MoveToolToSplit.icon(),
                            Builtin::MoveToolToSplit,
                        );
                    }
                    add(
                        "close-fullscreen-tool",
                        "Close Tool",
                        IconName::X,
                        Builtin::CloseTool,
                    );
                }
                _ => {}
            }
        }
        div()
            .h(px(TITLE_BAR_HEIGHT))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(4.))
            .pr(px(8.))
            .border_b_1()
            .border_color(theme.border)
            .child(
                div().flex().flex_1().min_w_0().h_full().child(left).child(
                    title
                        .context_menu(self.menu_for(MenuFor::Window, self.origin(), cx))
                        .occlude(true),
                ),
            )
            .child(self.title_bar_controls(viewport - leading, controls, cx))
    }
}

impl Render for WorkspaceView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if window.viewport_size() != self.viewport {
            self.viewport = window.viewport_size();
            self.reveal(
                self.rename
                    .as_ref()
                    .map_or_else(|| self.origin(), |edit| edit.target),
            );
            self.reveal_palette_selection(cx);
        }
        if self.zoomed.is_some()
            && (self.presented_focus() != self.zoomed
                || !self
                    .active()
                    .and_then(Workspace::visible_tab)
                    .is_some_and(|tab| tab.right.is_some()))
        {
            self.zoomed = None;
        }
        let zoomed = self.zoomed.is_some();
        let theme = cx.theme();
        let fullscreen_id = self
            .fullscreen_surface()
            .filter(|id| self.extensions.contains_key(id));
        let animate_tools = settings::current(cx).interface.tool_animations;
        let previous_fullscreen = std::mem::replace(&mut self.last_drawn_fullscreen, fullscreen_id);
        if !animate_tools || fullscreen_id.is_some() {
            self.tool_return_fade = None;
        } else if previous_fullscreen.is_some() {
            self.tool_return_fade = Some(Instant::now());
        }
        let fullscreen = fullscreen_id.and_then(|id| self.extensions.get(&id));
        let sidebar = if zoomed || fullscreen.is_some() {
            None
        } else {
            self.sidebar_extent(window, cx)
        };
        if sidebar.is_none() {
            self.tab_selection.clear();
        }
        let active = self.active();
        let bottom_bar = self.effective_bar(cx).position == BarPosition::Bottom;
        let warning = self
            .scene_warning
            .map(|warning| self.notice("layout-save-warning", warning.into(), true, cx));
        let area =
            div()
                .relative()
                .min_w_0()
                .h_full()
                .flex_1()
                .flex()
                .flex_col()
                .children(self.recovery_notice(cx))
                .children(warning)
                .children((!self.message.is_empty()).then(|| {
                    let connecting = self.message == "Connecting…";
                    self.notice("workspace-status", self.message.clone(), !connecting, cx)
                        .children((!self.connected && !connecting).then(|| {
                            Button::new("reconnect-workspaces")
                                .small()
                                .outline()
                                .label("Reconnect")
                                .on_click(cx.listener(|view, _, window, cx| {
                                    view.perform(Builtin::Reconnect, window, cx)
                                }))
                        }))
                        .children(self.connected.then(|| {
                            Button::new("dismiss-error")
                                .small()
                                .ghost()
                                .icon(IconName::X)
                                .accessibility_label("Dismiss message")
                                .tooltip("Dismiss message")
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.message.clear();
                                    cx.notify();
                                }))
                        }))
                }))
                .children(self.project_configuration_error().map(|message| {
                    self.notice("project-config-error", message.to_owned(), true, cx)
                }))
                .children(self.custom.error.as_ref().map(|error| {
                    self.notice("config-error", error.clone(), true, cx).child(
                        Button::new("dismiss-config-error")
                            .small()
                            .ghost()
                            .icon(IconName::X)
                            .accessibility_label("Dismiss configuration error")
                            .tooltip("Dismiss configuration error")
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.custom.error = None;
                                cx.notify();
                            })),
                    )
                }))
                .child(
                    div()
                        .min_h_0()
                        .min_w_0()
                        .flex_1()
                        .relative()
                        .children(self.fullscreen_surface().and_then(|id| {
                            fullscreen.map(|tool| {
                                div()
                                    .id(format!("pane-{id}"))
                                    .test_support()
                                    .role(Role::Group)
                                    .aria_label("Focused extension pane")
                                    .size_full()
                                    .flex()
                                    .flex_col()
                                    .child(tool.view())
                                    .map(|pane| {
                                        if animate_tools {
                                            pane.with_animation(
                                                format!("fullscreen-tool-enter-{id}"),
                                                Animation::new(TOOL_TRANSITION_DURATION),
                                                |pane, progress| pane.opacity(progress),
                                            )
                                            .into_any_element()
                                        } else {
                                            pane.into_any_element()
                                        }
                                    })
                            })
                        }))
                        .children(
                            active
                                .filter(|_| fullscreen.is_none() && self.scenes.active.is_none())
                                .map(|item| self.terminal_area(item, cx)),
                        )
                        .children(self.scenes.current().map(|s| self.scene_area(s, cx)))
                        .children(
                            (active.is_none() && self.connected && self.scenes.active.is_none())
                                .then(|| self.empty_area(None, cx)),
                        )
                        // Paint above the content without retaining the hidden extension or its input.
                        .children(
                            self.tool_return_fade
                                .filter(|started| started.elapsed() < TOOL_TRANSITION_DURATION)
                                .map(|_| {
                                    div()
                                        .absolute()
                                        .inset_0()
                                        .bg(theme.background)
                                        .with_animation(
                                            "fullscreen-tool-return",
                                            Animation::new(TOOL_TRANSITION_DURATION),
                                            |veil, progress| veil.opacity(1.0 - progress),
                                        )
                                }),
                        ),
                )
                .children(self.scratch_panel(window, cx))
                .children(self.undo_notice(cx))
                // Block the old PTY, leaving the sidebar available for the
                // second click of a double-click on a previously inactive tab.
                .children(self.navigation.as_ref().map(|pending| {
                    div()
                        .id("switching-terminal")
                        .test_support()
                        .role(Role::Status)
                        .aria_label("Switching terminal")
                        .absolute()
                        .inset_0()
                        .occlude()
                        .flex()
                        .justify_center()
                        .items_start()
                        .children(pending.show_progress.then(|| {
                            div()
                                .id("navigation-progress")
                                .test_support()
                                .role(Role::Status)
                                .aria_label("Switching terminal…")
                                .mt_2()
                                .px_3()
                                .py_1()
                                .rounded_md()
                                .bg(theme.popover)
                                .text_color(theme.popover_foreground)
                                .border_1()
                                .border_color(theme.border)
                                .text_sm()
                                .child("Switching terminal…")
                        }))
                }));
        div()
            .relative()
            .size_full()
            .flex()
            .bg(theme.background)
            .text_color(theme.foreground)
            .track_focus(&self.focus)
            // Blank chrome should leave the terminal ready for typing.
            .on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default())
            .on_mouse_down(MouseButton::Right, |_, w, _| w.prevent_default())
            .on_mouse_down(MouseButton::Middle, |_, w, _| w.prevent_default())
            .capture_any_mouse_down(cx.listener(|view, event: &MouseDownEvent, window, cx| {
                if event.button == MouseButton::Left {
                    view.tab_selection.begin_press(
                        !event.modifiers.platform
                            && !event.modifiers.shift
                            && view.menu.is_none()
                            && !window.has_active_dialog(cx),
                    );
                }
            }))
            .capture_any_mouse_up(cx.listener(|view, event: &MouseUpEvent, window, cx| {
                if event.button == MouseButton::Left {
                    if view.tab_selection.release(cx.has_active_drag()) {
                        cx.notify();
                    }
                    view.release_bar_drag(window, cx);
                }
            }))
            .capture_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                if view.picker.is_some() {
                    view.picker_key(event, window, cx);
                    return;
                }
                if (event.keystroke.key == "escape" && view.bar_edit_key(window, cx))
                    || view.dashboard_key(event, window, cx)
                    || view.switcher_key(event, window, cx)
                {
                    cx.stop_propagation();
                } else if event.keystroke.key == "escape" && view.drag.take().is_some() {
                    cx.stop_propagation();
                    cx.notify();
                } else if event.keystroke.key == "escape" && view.dragged_tab(cx).is_some() {
                    cx.stop_active_drag(window);
                    view.tab_drag = None;
                    cx.stop_propagation();
                    cx.notify();
                } else {
                    // Leave Escape available to a focused terminal or editor.
                    if event.keystroke.key == "escape"
                        && event.keystroke.modifiers == Modifiers::default()
                        && view.menu.is_none()
                        && view.rename.is_none()
                        && view.palette.is_none()
                        && !window.has_active_dialog(cx)
                        && !settings::is_open(window, cx)
                        && view.tab_selection.clear()
                    {
                        cx.notify();
                    }
                    view.custom_key(event, window, cx);
                }
            }))
            .capture_key_up(cx.listener(|view, event: &KeyUpEvent, _, cx| {
                if event.keystroke.key == "tab" && std::mem::take(&mut view.switcher_tab_held) {
                    cx.stop_propagation();
                }
            }))
            .on_modifiers_changed(
                cx.listener(|view, event: &ModifiersChangedEvent, window, cx| {
                    if view.switcher.is_some() && !event.modifiers.control {
                        view.confirm_switcher(window, cx);
                        cx.stop_propagation();
                    }
                }),
            )
            .on_action(cx.listener(|view, _: &CloseWindow, window, cx| {
                view.close_file_or_window(window, cx)
            }))
            .on_action(cx.listener(|view, _: &OpenPalette, window, cx| {
                if view.picker.is_some() {
                    return;
                }
                view.dismiss_switcher(window, cx);
                view.bar.popover = None;
                if view.palette.take().is_some() {
                    view.restore_focus(window, cx);
                    cx.notify();
                } else {
                    view.dismiss_menu(cx);
                    view.finish_rename(true, cx);
                    view.show_palette(window, cx);
                }
            }))
            .map(|root| self.bind_commands(root, cx))
            .flex_col()
            .children(self.switcher_mouse_capture(cx))
            .when(!zoomed, |el| {
                el.child(self.workspace_toolbar(sidebar, window, cx))
            })
            .when(!zoomed, |el| {
                el.children(self.extension_bar(BarPosition::Top, None, window, cx))
            })
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .id("workspace-content")
                    .relative()
                    .when(!zoomed, |el| {
                        el.children(self.extension_bar(BarPosition::Left, None, window, cx))
                    })
                    .children(sidebar.map(|width| self.sidebar(width, !bottom_bar, window, cx)))
                    .child(area)
                    .when(!zoomed, |el| {
                        el.children(self.extension_bar(BarPosition::Right, None, window, cx))
                    })
                    .children(self.dashboard_element(window, cx)),
            )
            .when(!zoomed, |el| {
                el.children(self.extension_bar(BarPosition::Bottom, sidebar, window, cx))
            })
            .children(self.drag.is_some().then(|| {
                div()
                    .absolute()
                    .inset_0()
                    .occlude()
                    .when(
                        self.drag.is_some_and(|drag| drag.divider.stacked()),
                        |element| element.cursor_row_resize(),
                    )
                    .when(
                        self.drag.is_some_and(|drag| !drag.divider.stacked()),
                        |element| element.cursor_col_resize(),
                    )
                    .on_mouse_move(cx.listener(|view, e: &MouseMoveEvent, _, cx| {
                        if let Some(drag) = &mut view.drag {
                            if e.pressed_button == Some(MouseButton::Left) {
                                drag.current = drag.divider.coordinate(e.position);
                            } else {
                                view.drag = None;
                            }
                            cx.notify();
                        }
                    }))
                    .on_mouse_up(MouseButton::Left, cx.listener(Self::finish_drag))
                    .on_mouse_up_out(MouseButton::Left, cx.listener(Self::finish_drag))
            }))
            .children(self.bar_editor(window, cx))
            .children(self.floating_rename(window, cx))
            .children(self.palette_element(window, cx))
            .children(self.switcher_element(window, cx))
            .children(self.picker_element(cx))
    }
}
