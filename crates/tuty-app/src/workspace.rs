//! Native window projection of the server workspace tree.
mod connection;
mod custom;
mod palette;
mod sidebar;
mod tab_drag;

use crate::{CloseWindow, NewSession, Reconnect, Terminate, settings, terminal::TerminalView};
use connection::{Command, Connection, ShellRestore, Update};
use gpui_kit::{
    assets::IconName,
    component::{Icon, Sizable},
};
use gpui_kit::{
    component::{
        ActiveTheme, Disableable,
        button::{Button, ButtonVariants},
        input::InputState,
    },
    prelude::FluentBuilder,
    *,
};
use palette::{Builtin, Palette, Target};
use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    path::PathBuf,
    rc::Rc,
    time::Duration,
};
use tab_drag::TabDrag;
use tuty_protocol::{
    Launch, Layout, LayoutAction, Placement, Request, SessionId, SurfaceId, Tab, TabId, Workspace,
    WorkspaceId,
};

actions!(
    workspace,
    [
        OpenPalette,
        OpenProject,
        SplitRight,
        ToggleOverlay,
        NextWorkspace,
        NextTab,
        NextPane,
    ]
);

pub(super) fn bind(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-o", OpenProject, None),
        KeyBinding::new("cmd-t", NewSession, None),
        KeyBinding::new("cmd-d", SplitRight, None),
        KeyBinding::new("cmd-shift-j", ToggleOverlay, None),
        KeyBinding::new("cmd-alt-right", NextTab, None),
        KeyBinding::new("cmd-alt-down", NextWorkspace, None),
        KeyBinding::new("cmd-alt-up", NextPane, None),
    ]);
}

struct Pane {
    session: SessionId,
    view: Entity<TerminalView>,
    _focus: Subscription,
    visible: bool,
}
pub(super) struct WorkspaceView {
    socket: PathBuf,
    connection: Connection,
    layout: Option<Layout>,
    expanded: HashSet<WorkspaceId>,
    panes: HashMap<SurfaceId, Pane>,
    restores: HashMap<SurfaceId, ShellRestore>,
    focus: FocusHandle,
    palette_input: Entity<InputState>,
    palette: Option<Palette>,
    connected: bool,
    custom: custom::Commands,
    message: String,
    split_bounds: Rc<Cell<Bounds<Pixels>>>,
    sidebar_width: f32,
    sidebar_hidden: bool,
    resizing: bool,
    drag: Option<(TabId, u16)>,
    tab_drag: Option<TabDrag>,
    navigation: Option<u64>,
    next_navigation: u64,
}
impl WorkspaceView {
    pub fn new(socket: PathBuf, cwd: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let connection = Connection::start(socket.clone(), cwd);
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
        let palette_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Search commands, tabs and workspaces")
        });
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
        Self {
            socket,
            connection,
            layout: None,
            expanded: HashSet::new(),
            panes: HashMap::new(),
            restores: HashMap::new(),
            focus,
            palette_input,
            palette: None,
            connected: false,
            custom: custom::Commands::default(),
            message: "Connecting…".into(),
            split_bounds: Rc::new(Cell::new(Bounds::default())),
            sidebar_width: 220.,
            sidebar_hidden: false,
            resizing: false,
            drag: None,
            tab_drag: None,
            navigation: None,
            next_navigation: 0,
        }
    }

    fn send(&mut self, command: Command, cx: &mut Context<Self>) {
        if let Err(error) = self.connection.send(command) {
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
        self.next_navigation += 1;
        let navigation = Some(self.next_navigation);
        let command = Command::Request {
            request,
            navigation,
        };
        match self.connection.send(command) {
            Ok(()) => {
                self.navigation = navigation;
                self.focus.focus(window, cx);
            }
            Err(error) => {
                self.message = error.to_string();
                self.restore_focus(window, cx);
            }
        }
        cx.notify();
    }

    fn active(&self) -> Option<&Workspace> {
        self.layout.as_ref()?.tree.active_workspace()
    }

    fn apply(&mut self, update: Update, window: &mut Window, cx: &mut Context<Self>) {
        let completed = self.navigation.is_some() && self.navigation == update.navigation;
        if completed {
            self.navigation = None;
        }
        let changed = completed
            || update.layout.is_some()
            || update.connected.is_some()
            || update.message.is_some()
            || update.restores.is_some()
            || update.commands.is_some();
        if let Some(connected) = update.connected {
            self.connected = connected;
        }
        if let Some(message) = update.message {
            self.message = message;
        }
        if let Some(restores) = update.restores {
            self.restores = restores;
        }
        if let Some(commands) = update.commands {
            self.configure(commands, cx);
        }
        if let Some(layout) = update.layout {
            let previous = self.active().and_then(Workspace::focused);
            let visible = layout
                .tree
                .active_workspace()
                .and_then(Workspace::visible_tab);
            self.panes.retain(|id, pane| {
                layout
                    .surface(*id)
                    .is_some_and(|surface| surface.session == Some(pane.session))
            });
            for (&id, pane) in &mut self.panes {
                let shown = visible.is_some_and(|tab| tab.surfaces().any(|surface| surface == id));
                if pane.visible != shown {
                    pane.visible = shown;
                    pane.view.update(cx, |view, cx| view.visibility(shown, cx));
                }
            }
            let mut needs_focus = false;
            for id in visible.into_iter().flat_map(Tab::surfaces) {
                if !self.panes.contains_key(&id)
                    && let Some(session) = layout.surface(id).and_then(|surface| surface.session)
                {
                    let pane =
                        cx.new(|cx| TerminalView::pane(self.socket.clone(), session, window, cx));
                    cx.subscribe(&pane, |_, _, _: &crate::terminal::TitleChanged, cx| {
                        cx.notify()
                    })
                    .detach();
                    let focus = pane.focus_handle(cx);
                    let subscription = cx.on_focus(&focus, window, move |view, _, cx| {
                        if view.active().and_then(Workspace::focused) != Some(id) {
                            view.action(LayoutAction::Focus { surface: id }, cx);
                        }
                    });
                    self.panes.insert(
                        id,
                        Pane {
                            session,
                            view: pane,
                            _focus: subscription,
                            visible: true,
                        },
                    );
                    needs_focus |= visible.is_some_and(|tab| tab.focus == id);
                }
            }
            self.expanded
                .retain(|id| layout.tree.workspace(*id).is_some());
            if let Some(active) = layout.tree.active_workspace()
                && self.active().map(|old| (old.id, old.active_tab))
                    != Some((active.id, active.active_tab))
            {
                self.expanded.insert(active.id);
            }
            self.layout = Some(layout);
            if self.palette.is_none()
                && !settings::is_open(window, cx)
                && self.navigation.is_none()
                && (needs_focus || previous != self.active().and_then(Workspace::focused))
            {
                self.restore_focus(window, cx);
            }
        }
        if completed && self.palette.is_none() && !settings::is_open(window, cx) {
            self.restore_focus(window, cx);
        }
        if changed {
            cx.notify();
        }
    }

    pub(super) fn restore_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.navigation.is_none()
            && let Some(pane) = self
                .active()
                .and_then(Workspace::focused)
                .and_then(|id| self.panes.get(&id))
        {
            cx.focus_view(&pane.view, window);
        } else {
            self.focus.focus(window, cx);
        }
    }

    pub(super) fn prepare_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.take().is_some() {
            cx.notify();
        }
        self.focus.focus(window, cx);
    }

    fn pick_directory(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Open project folder".into()),
        });
        cx.spawn_in(window, async move |view, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            if let Some(root) = paths.into_iter().next() {
                let _ = view.update_in(cx, |view, window, cx| {
                    view.navigate(
                        Request::Layout(LayoutAction::CreateWorkspace { root, name: None }),
                        window,
                        cx,
                    )
                });
            }
        })
        .detach();
    }

    fn launch(&mut self, placement: Placement, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(workspace) = self.active().map(|item| item.id) {
            self.launch_in(workspace, placement, window, cx);
        }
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

    fn perform(&mut self, action: Builtin, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            Builtin::ToggleSidebar => {
                self.sidebar_hidden = !self.sidebar_hidden;
                cx.notify();
            }
            Builtin::OpenProject => self.pick_directory(window, cx),
            Builtin::Settings => {
                self.restore_focus(window, cx);
                window.dispatch_action(Box::new(settings::OpenSettings), cx);
            }

            Builtin::Reconnect => {
                self.send(Command::Reconnect, cx);
                for pane in self.panes.values().filter(|pane| pane.visible) {
                    pane.view.update(cx, TerminalView::reconnect);
                }
            }
            Builtin::NextWorkspace => {
                if let Some(layout) = &self.layout
                    && let Some(index) = layout
                        .tree
                        .workspaces
                        .iter()
                        .position(|item| Some(item.id) == layout.tree.active)
                {
                    let workspace =
                        layout.tree.workspaces[(index + 1) % layout.tree.workspaces.len()].id;
                    self.navigate(
                        Request::Layout(LayoutAction::ActivateWorkspace { workspace }),
                        window,
                        cx,
                    );
                }
            }
            other => {
                let Some(workspace) = self.active() else {
                    return;
                };
                let id = workspace.id;
                let tab = workspace.visible_tab();
                let focus = workspace.focused();
                let operation = match other {
                    Builtin::NewTab => return self.launch(Placement::Tab, window, cx),
                    Builtin::NewOverlay => return self.launch(Placement::Overlay, window, cx),
                    Builtin::SplitRight => {
                        if let Some(tab) =
                            tab.filter(|tab| !workspace.overlay_visible && tab.right.is_none())
                        {
                            self.launch(Placement::Right { tab: tab.id }, window, cx);
                        }
                        return;
                    }
                    Builtin::ToggleOverlay if workspace.overlay.is_empty() => {
                        return self.launch(Placement::Overlay, window, cx);
                    }
                    Builtin::ToggleOverlay => LayoutAction::Overlay {
                        workspace: id,
                        visible: None,
                    },
                    Builtin::CloseProject => LayoutAction::CloseWorkspace { workspace: id },
                    Builtin::NextTab => {
                        let items = if workspace.overlay_visible {
                            &workspace.overlay
                        } else {
                            &workspace.tabs
                        };
                        let Some(index) =
                            tab.and_then(|tab| items.iter().position(|item| item.id == tab.id))
                        else {
                            return;
                        };
                        LayoutAction::ActivateTab {
                            workspace: id,
                            tab: items[(index + 1) % items.len()].id,
                        }
                    }
                    Builtin::NextPane => {
                        let Some(tab) = tab else { return };
                        let Some(right) = tab.right else { return };
                        LayoutAction::Focus {
                            surface: if tab.focus == tab.left {
                                right
                            } else {
                                tab.left
                            },
                        }
                    }
                    Builtin::Terminate => {
                        if let Some(id) = focus
                            .and_then(|surface| self.panes.get(&surface))
                            .map(|pane| pane.session)
                        {
                            settings::confirm_terminate(window, cx, move |view, cx| {
                                view.request(Request::Terminate { id }, cx)
                            });
                        }
                        return;
                    }
                    Builtin::RenameTab => {
                        if let Some(tab) = tab {
                            self.show_palette(Some((tab.id, tab.name.clone())), window, cx);
                        }
                        return;
                    }
                    Builtin::CloseTab | Builtin::MoveTabToOverlay | Builtin::MoveTabToWorkspace => {
                        let Some(tab) = tab else { return };
                        let source = TabDrag {
                            workspace: id,
                            tab: tab.id,
                            overlay: workspace.overlay_visible,
                        };
                        if matches!(other, Builtin::CloseTab) {
                            self.close_tab(source, window, cx);
                        } else {
                            self.move_tab(
                                source,
                                matches!(other, Builtin::MoveTabToOverlay),
                                None,
                                false,
                                window,
                                cx,
                            );
                        }
                        return;
                    }
                    Builtin::ClosePane => {
                        let Some(surface) = focus else { return };
                        LayoutAction::Close { surface }
                    }
                    Builtin::MoveToTab
                    | Builtin::MoveToOverlay
                    | Builtin::MoveLeft
                    | Builtin::MoveRight => {
                        let Some(surface) = focus else { return };
                        let placement = match other {
                            Builtin::MoveToTab => Placement::Tab,
                            Builtin::MoveToOverlay => Placement::Overlay,
                            _ => {
                                let Some(tab) = workspace.active_tab else {
                                    return;
                                };
                                if matches!(other, Builtin::MoveLeft) {
                                    Placement::Left { tab }
                                } else {
                                    Placement::Right { tab }
                                }
                            }
                        };
                        LayoutAction::Move { surface, placement }
                    }
                    _ => return,
                };
                self.navigate(Request::Layout(operation), window, cx);
            }
        }
    }

    fn target(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        let origin = self.palette.take().map(|palette| palette.origin);
        match target {
            Target::Builtin(command) => {
                if origin.is_some_and(|origin| origin != self.origin()) {
                    self.message = "The active terminal changed while the palette was open".into();
                    self.restore_focus(window, cx);
                } else {
                    self.restore_focus(window, cx);
                    self.perform(command, window, cx);
                }
            }
            Target::Navigate(action) => self.navigate(Request::Layout(action), window, cx),
            Target::User { workspace, id } => self.user_command(workspace, id, window, cx),
        }
        cx.notify();
    }

    fn drag_ratio(&self, x: Pixels) -> u16 {
        let bounds = self.split_bounds.get();
        let width = bounds.size.width - px(6.);
        if width <= px(0.) {
            return 500;
        }
        (((x - bounds.left() - px(3.)) / width * 1000.) as u16).clamp(100, 900)
    }

    fn finish_sidebar_resize(&mut self, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.resizing = false;
        cx.notify();
    }
    fn finish_drag(&mut self, event: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let Some((tab, _)) = self.drag.take() {
            self.action(
                LayoutAction::Resize {
                    tab,
                    ratio: self.drag_ratio(event.position.x),
                },
                cx,
            );
            cx.notify();
        }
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
        let surface = self.layout.as_ref().and_then(|layout| layout.surface(id));
        let theme = cx.theme();
        let restore_error = match self.restores.get(&id) {
            Some(ShellRestore::Failed(error)) => Some(error),
            _ => None,
        };
        let restored = matches!(self.restores.get(&id), Some(ShellRestore::Replaced(session))
            if view.is_some_and(|pane| pane.session == *session));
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
            .aria_label(if focused {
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
                div()
                    .flex_shrink_0()
                    .px_2()
                    .py_1()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("New shell started. The previous process is no longer running.")
            }))
            .children(view.map(|pane| div().flex_1().min_h_0().child(pane.view.clone())))
            .children((focused && split).then(|| {
                div()
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .right_0()
                    .h(px(1.))
                    .bg(theme.primary)
            }))
            .children(view.is_none().then_some(empty))
            .children(view.filter(|pane| pane.view.read(cx).exited()).map(|_| {
                div().absolute().right_3().top_2().child(
                    Button::new(format!("restart-{id}"))
                        .label("Restart shell")
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.request(Request::Restore { surface: id }, cx)
                        })),
                )
            }))
            .children((!focused && split).then(|| {
                div().absolute().inset_0().bg(black()
                    .opacity(f32::from(settings::current(cx).appearance.inactive_mute) / 100.))
            }))
    }

    fn terminal_area(&self, workspace: &Workspace, cx: &Context<Self>) -> AnyElement {
        let Some(tab) = workspace.visible_tab() else {
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    Button::new("empty-terminal")
                        .label("New terminal tab")
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.perform(Builtin::NewTab, window, cx)
                        })),
                )
                .into_any_element();
        };
        let left = self.pane(tab.left, tab.focus == tab.left, tab.right.is_some(), cx);
        let Some(right) = tab.right else {
            return left.into_any_element();
        };
        let tab_id = tab.id;
        let ratio = self
            .drag
            .filter(|(id, _)| *id == tab_id)
            .map_or(tab.ratio, |(_, ratio)| ratio);
        let bounds = self.split_bounds.clone();
        let divider = cx.theme().border;
        let accent = cx.theme().primary;
        div()
            .size_full()
            .min_w_0()
            .min_h_0()
            .flex()
            .on_children_prepainted(move |children, _, _| {
                if let (Some(first), Some(last)) = (children.first(), children.last()) {
                    bounds.set(Bounds::new(
                        first.origin,
                        size(last.right() - first.left(), first.size.height),
                    ));
                }
            })
            .id("split")
            .on_mouse_move(cx.listener(|view, event: &MouseMoveEvent, _, cx| {
                if let Some((tab, _)) = view.drag {
                    if event.pressed_button == Some(MouseButton::Left) {
                        view.drag = Some((tab, view.drag_ratio(event.position.x)));
                    } else {
                        view.drag = None;
                    }
                    cx.notify();
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::finish_drag))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::finish_drag))
            .child(
                div()
                    .w(relative(f32::from(ratio) / 1000.))
                    .min_w_0()
                    .flex_shrink_0()
                    .h_full()
                    .child(left),
            )
            .child(
                div()
                    .id("split-divider")
                    .test_support()
                    .role(Role::Splitter)
                    .aria_label("Split divider")
                    .w(px(6.))
                    .h_full()
                    .flex_shrink_0()
                    .cursor_col_resize()
                    .flex()
                    .justify_center()
                    .bg(settings::colors(cx).background_hsla())
                    .child(div().w(px(1.)).h_full().bg(divider))
                    .hover(|style| style.bg(accent))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, event: &MouseDownEvent, _, cx| {
                            view.drag = Some((tab_id, view.drag_ratio(event.position.x)));
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    ),
            )
            .child(div().flex_1().min_w_0().h_full().child(self.pane(
                right,
                right == tab.focus,
                true,
                cx,
            )))
            .into_any_element()
    }

    fn overlay_tabs(&self, item: &Workspace, cx: &Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let workspace = item.id;
        div()
            .flex()
            .w_full()
            .min_h(px(42.))
            .flex_shrink_0()
            .items_center()
            .gap_1()
            .px_2()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .id("overlay-tabs")
                    .role(Role::TabList)
                    .aria_label("Overlay tabs")
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_1()
                    .overflow_x_scroll()
                    .children(item.overlay.iter().map(|tab| {
                        let id = tab.id;
                        let selected = item.overlay_tab == Some(id);
                        use gpui_kit::component::menu::{ContextMenuExt, PopupMenuItem};
                        let source = TabDrag {
                            workspace,
                            tab: id,
                            overlay: true,
                        };
                        let title = self.tab_title(tab, cx);
                        let name = tab.name.clone();
                        let view = cx.weak_entity();
                        self.tab_drag_source(source, title.clone(), cx)
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .rounded_md()
                            .when(selected, |this| this.bg(theme.muted))
                            .child(
                                Button::new(format!("tab-{id}"))
                                    .small()
                                    .ghost()
                                    .label(title)
                                    .aria_selected(selected)
                                    .on_click(cx.listener(move |view, _, window, cx| {
                                        view.navigate(
                                            Request::Layout(LayoutAction::ActivateTab {
                                                workspace,
                                                tab: id,
                                            }),
                                            window,
                                            cx,
                                        );
                                    })),
                            )
                            .child(
                                crate::hint(format!("hint-close-{id}"), "Close overlay tab").child(
                                    Button::new(format!("close-tab-{id}"))
                                        .small()
                                        .ghost()
                                        .icon(Icon::new(IconName::X))
                                        .accessibility_label("Close overlay tab")
                                        .on_click(cx.listener(move |view, _, window, cx| {
                                            view.close_tab(source, window, cx);
                                        })),
                                ),
                            )
                            .context_menu(move |menu, _, _| {
                                let rename = view.clone();
                                let move_view = view.clone();
                                let close = view.clone();
                                let name = name.clone();
                                menu.item(PopupMenuItem::new("Rename Tab").on_click(
                                    move |_, window, cx| {
                                        let _ = rename.update(cx, |view, cx| {
                                            view.show_palette(Some((id, name.clone())), window, cx)
                                        });
                                    },
                                ))
                                .item(PopupMenuItem::new("Move to Workspace").on_click(
                                    move |_, window, cx| {
                                        let _ = move_view.update(cx, |view, cx| {
                                            view.move_tab(source, false, None, false, window, cx)
                                        });
                                    },
                                ))
                                .item(
                                    PopupMenuItem::new("Close Tab").on_click(
                                        move |_, window, cx| {
                                            let _ = close.update(cx, |view, cx| {
                                                view.close_tab(source, window, cx)
                                            });
                                        },
                                    ),
                                )
                            })
                    })),
            )
            .child(self.tool(
                "new-overlay-tab",
                IconName::Plus,
                "New overlay tab",
                Builtin::NewOverlay,
                cx,
            ))
    }

    fn tab_title(&self, tab: &Tab, cx: &App) -> String {
        if tab.automatic_title
            && let Some(title) = self
                .panes
                .get(&tab.focus)
                .and_then(|pane| pane.view.read(cx).title())
        {
            return title.to_owned();
        }
        tab.name.clone()
    }
    fn tool(
        &self,
        id: &'static str,
        icon: IconName,
        label: &'static str,
        action: Builtin,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        crate::hint(format!("hint-{id}"), label).child(
            Button::new(id)
                .small()
                .icon(Icon::new(icon))
                .accessibility_label(label)
                .ghost()
                .disabled(!self.available(action))
                .on_click(cx.listener(move |v, _, w, cx| v.perform(action, w, cx))),
        )
    }
    fn workspace_toolbar(&self, window: &Window, cx: &Context<Self>) -> impl IntoElement + use<> {
        let opts = &settings::current(cx).interface;
        let active = self.active();
        let name = active
            .filter(|_| opts.workspace_name)
            .map(|w| w.name.clone());
        let session = active
            .filter(|_| opts.session_name)
            .and_then(|w| w.visible_tab())
            .map(|tab| self.tab_title(tab, cx));
        let title = name
            .into_iter()
            .chain(session)
            .collect::<Vec<_>>()
            .join("  /  ");
        div()
            .h(px(32.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap_1()
            .pr_2()
            .pl(px(if window.is_fullscreen() { 8. } else { 82. }))
            .border_b_1()
            .border_color(cx.theme().border)
            .children(
                ((opts.sidebar_toggle || self.sidebar_hidden)
                    && !active.is_some_and(|item| item.overlay_visible)
                    && window.viewport_size().width >= px(350.))
                .then(|| {
                    self.tool(
                        "toggle-sidebar",
                        IconName::PanelLeft,
                        if self.sidebar_hidden {
                            "Show Sidebar"
                        } else {
                            "Hide Sidebar"
                        },
                        Builtin::ToggleSidebar,
                        cx,
                    )
                }),
            )
            .child(
                div()
                    .id("title-drag")
                    .flex_1()
                    .h_full()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .window_control_area(WindowControlArea::Drag)
                    .child(
                        div()
                            .truncate()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(title),
                    ),
            )
            .children(self.tab_transfer_target(cx))
            .children(opts.split.then(|| {
                self.tool(
                    "split-right",
                    IconName::Columns2,
                    "Split right  ⌘D",
                    Builtin::SplitRight,
                    cx,
                )
            }))
            .children(opts.overlay.then(|| {
                self.tool(
                    "show-overlay",
                    IconName::Layers,
                    "Toggle overlay  ⇧⌘J",
                    Builtin::ToggleOverlay,
                    cx,
                )
            }))
            .children(opts.new_terminal.then(|| {
                self.tool(
                    "new-terminal",
                    IconName::SquareTerminal,
                    "New terminal tab  ⌘T",
                    Builtin::NewTab,
                    cx,
                )
            }))
    }
}

impl Render for WorkspaceView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let active = self.active();

        let area = div()
            .relative()
            .min_w_0()
            .h_full()
            .flex_1()
            .flex()
            .flex_col()
            .children(
                (!self.message.is_empty())
                    .then(|| div().px_3().py_2().text_sm().child(self.message.clone())),
            )
            .children(
                self.custom
                    .error
                    .as_ref()
                    .map(|error| div().px_3().py_2().text_sm().child(error.clone())),
            )
            .children(
                (!self.connected && !self.message.is_empty() && self.message != "Connecting…")
                    .then(|| {
                        Button::new("reconnect-workspaces")
                            .label("Reconnect")
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.perform(Builtin::Reconnect, window, cx)
                            }))
                    }),
            )
            .child(
                div()
                    .min_h_0()
                    .min_w_0()
                    .flex_1()
                    .relative()
                    .children(active.map(|item| self.terminal_area(item, cx)))
                    .children((active.is_none() && self.connected).then(|| {
                        div()
                            .size_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                Button::new("open-first-project")
                                    .label("Open project folder")
                                    .on_click(cx.listener(|view, _, window, cx| {
                                        view.perform(Builtin::OpenProject, window, cx)
                                    })),
                            )
                    })),
            );
        div()
            .relative()
            .size_full()
            .flex()
            .bg(theme.background)
            .text_color(theme.foreground)
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" && view.dragged_tab(cx).is_some() {
                    cx.stop_active_drag(window);
                    view.tab_drag = None;
                    cx.stop_propagation();
                    cx.notify();
                } else {
                    view.custom_key(event, window, cx);
                }
            }))
            .on_action(|_: &CloseWindow, window, _| window.remove_window())
            .on_action(cx.listener(|view, _: &OpenPalette, window, cx| {
                if view.palette.take().is_some() {
                    view.restore_focus(window, cx);
                    cx.notify();
                } else {
                    view.show_palette(None, window, cx);
                }
            }))
            .on_action(cx.listener(|view, _: &OpenProject, window, cx| {
                view.perform(Builtin::OpenProject, window, cx)
            }))
            .on_action(cx.listener(|view, _: &NewSession, window, cx| {
                view.perform(Builtin::NewTab, window, cx)
            }))
            .on_action(cx.listener(|view, _: &SplitRight, window, cx| {
                view.perform(Builtin::SplitRight, window, cx)
            }))
            .on_action(cx.listener(|view, _: &ToggleOverlay, window, cx| {
                view.perform(Builtin::ToggleOverlay, window, cx)
            }))
            .on_action(cx.listener(|view, _: &NextWorkspace, window, cx| {
                view.perform(Builtin::NextWorkspace, window, cx)
            }))
            .on_action(cx.listener(|view, _: &NextTab, window, cx| {
                view.perform(Builtin::NextTab, window, cx)
            }))
            .on_action(cx.listener(|view, _: &NextPane, window, cx| {
                view.perform(Builtin::NextPane, window, cx)
            }))
            .on_action(cx.listener(|view, _: &Reconnect, window, cx| {
                view.perform(Builtin::Reconnect, window, cx)
            }))
            .on_action(cx.listener(|view, _: &Terminate, window, cx| {
                view.perform(Builtin::Terminate, window, cx)
            }))
            .flex_col()
            .child(self.workspace_toolbar(window, cx))
            .children(
                active
                    .filter(|item| item.overlay_visible)
                    .map(|item| self.overlay_tabs(item, cx)),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .id("workspace-content")
                    .children(
                        (!active.is_some_and(|item| item.overlay_visible)
                            && !self.sidebar_hidden
                            && window.viewport_size().width >= px(350.))
                        .then(|| self.sidebar(window.viewport_size().width, cx)),
                    )
                    .child(area),
            )
            .children(self.resizing.then(|| {
                div()
                    .absolute()
                    .inset_0()
                    .occlude()
                    .cursor_col_resize()
                    .on_mouse_move(cx.listener(|view, e: &MouseMoveEvent, w, cx| {
                        if view.resizing {
                            view.resizing = e.pressed_button == Some(MouseButton::Left);
                            view.sidebar_width = f32::from(e.position.x).clamp(
                                150.,
                                (f32::from(w.viewport_size().width) - 200.).clamp(150., 520.),
                            );
                            cx.notify();
                        }
                    }))
                    .on_mouse_up(MouseButton::Left, cx.listener(Self::finish_sidebar_resize))
                    .on_mouse_up_out(MouseButton::Left, cx.listener(Self::finish_sidebar_resize))
            }))
            .children(self.navigation.map(|_| {
                div()
                    .absolute()
                    .inset_0()
                    .occlude()
                    .flex()
                    .justify_center()
                    .items_start()
                    .child(
                        gpui_kit::component::label::Label::new("Switching terminal…")
                            .id("switching-terminal"),
                    )
            }))
            .children(self.palette_element(cx))
    }
}
