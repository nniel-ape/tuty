//! Native window projection of the server workspace tree.
mod connection;
mod custom;
mod palette;

use crate::{CloseWindow, NewSession, Reconnect, Terminate, terminal::TerminalView};
use connection::{Command, Connection, Update};
use gpui_kit::{
    component::{
        ActiveTheme,
        button::{Button, ButtonVariants},
        input::InputState,
    },
    prelude::FluentBuilder,
    *,
};
use palette::{Builtin, Palette, Target};
use std::{cell::Cell, collections::HashMap, path::PathBuf, rc::Rc, time::Duration};
use tuty_protocol::{
    Launch, Layout, LayoutAction, Placement, Request, SessionId, SurfaceId, Tab, TabId, Workspace,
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
    panes: HashMap<SurfaceId, Pane>,
    focus: FocusHandle,
    palette_input: Entity<InputState>,
    palette: Option<Palette>,
    connected: bool,
    custom: custom::Commands,
    message: String,
    split_bounds: Rc<Cell<Bounds<Pixels>>>,
    drag: Option<(TabId, u16)>,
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
                    palette.selected = 0;
                    cx.notify();
                }
            }
        })
        .detach();
        Self {
            socket,
            connection,
            layout: None,
            panes: HashMap::new(),
            focus,
            palette_input,
            palette: None,
            connected: false,
            custom: custom::Commands::default(),
            message: "Connecting…".into(),
            split_bounds: Rc::new(Cell::new(Bounds::default())),
            drag: None,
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
            || update.commands.is_some();
        if let Some(connected) = update.connected {
            self.connected = connected;
        }
        if let Some(message) = update.message {
            self.message = message;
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
            self.layout = Some(layout);
            if self.palette.is_none()
                && self.navigation.is_none()
                && (needs_focus || previous != self.active().and_then(Workspace::focused))
            {
                self.restore_focus(window, cx);
            }
        }
        if completed && self.palette.is_none() {
            self.restore_focus(window, cx);
        }
        if changed {
            cx.notify();
        }
    }

    fn restore_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(pane) = self
            .active()
            .and_then(Workspace::focused)
            .and_then(|id| self.panes.get(&id))
        {
            cx.focus_view(&pane.view, window);
        } else {
            self.focus.focus(window, cx);
        }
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
                let _ = view.update_in(cx, |view, _, cx| {
                    view.action(LayoutAction::CreateWorkspace { root, name: None }, cx)
                });
            }
        })
        .detach();
    }

    fn launch(&mut self, placement: Placement, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(workspace) = self.active().map(|item| item.id) {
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
    }

    fn perform(&mut self, action: Builtin, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            Builtin::OpenProject => self.pick_directory(window, cx),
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
                            self.request(Request::Terminate { id }, cx);
                        }
                        return;
                    }
                    Builtin::RenameTab => {
                        if let Some(tab) = tab {
                            self.show_palette(Some((tab.id, tab.name.clone())), window, cx);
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
    fn pane(&self, id: SurfaceId, focused: bool, cx: &Context<Self>) -> impl IntoElement + use<> {
        let view = self.panes.get(&id);
        let surface = self.layout.as_ref().and_then(|layout| layout.surface(id));
        let theme = cx.theme();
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
            .child(
                Button::new(format!("restore-{id}"))
                    .label("Start new shell")
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.request(Request::Restore { surface: id }, cx)
                    })),
            );
        div()
            .id(format!("pane-{id}"))
            .role(Role::Group)
            .aria_label("Terminal pane")
            .size_full()
            .min_w_0()
            .min_h_0()
            .relative()
            .flex()
            .flex_col()
            .overflow_hidden()
            .border_b_1()
            .border_color(if focused { theme.primary } else { theme.border })
            .children(view.map(|pane| pane.view.clone()))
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
    }

    fn workspace_activity(&self, workspace: &Workspace, cx: &Context<Self>) -> Vec<AnyElement> {
        let Some(layout) = &self.layout else {
            return Vec::new();
        };
        workspace
            .tabs()
            .flat_map(Tab::surfaces)
            .filter_map(|surface| {
                let session = layout.surface(surface)?.session?;
                let activity = layout.activity.get(&session)?;
                let message = activity
                    .notification
                    .as_ref()
                    .or(activity.status.as_ref())
                    .cloned();
                if message.is_none() && activity.progress.is_none() {
                    return None;
                }
                let theme = cx.theme();
                Some(
                    div()
                        .flex()
                        .gap_1()
                        .items_center()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .min_w_0()
                        .children(message.map(|message| div().truncate().child(message)))
                        .children(
                            activity
                                .progress
                                .map(|percent| div().flex_shrink_0().child(format!("{percent}%"))),
                        )
                        .into_any_element(),
                )
            })
            .collect()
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
        let left = self.pane(tab.left, tab.focus == tab.left, cx);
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
                    .role(Role::Splitter)
                    .aria_label("Split divider")
                    .w(px(6.))
                    .h_full()
                    .flex_shrink_0()
                    .cursor_col_resize()
                    .bg(divider)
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
                cx,
            )))
            .into_any_element()
    }

    fn tab_bar(
        &self,
        item: &Workspace,
        overlay: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let workspace = item.id;
        let (tabs, active) = if overlay {
            (&item.overlay, item.overlay_tab)
        } else {
            (&item.tabs, item.active_tab)
        };
        div()
            .flex()
            .w_full()
            .h(px(42.))
            .flex_shrink_0()
            .items_center()
            .gap_1()
            .px_2()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .id(if overlay { "overlay-tabs" } else { "main-tabs" })
                    .role(Role::TabList)
                    .aria_label(if overlay { "Overlay tabs" } else { "Main tabs" })
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_1()
                    .overflow_x_scroll()
                    .children(tabs.iter().map(|tab| {
                        let id = tab.id;
                        Button::new(format!("tab-{id}"))
                            .label(tab.name.clone())
                            .when(active == Some(id), |button| button.secondary())
                            .when(active != Some(id), |button| button.ghost())
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.navigate(
                                    Request::Layout(LayoutAction::ActivateTab {
                                        workspace,
                                        tab: id,
                                    }),
                                    window,
                                    cx,
                                )
                            }))
                    })),
            )
            .child(
                Button::new(if overlay {
                    "new-overlay-tab"
                } else {
                    "new-terminal-tab"
                })
                .label(if overlay {
                    "New overlay tab"
                } else {
                    "New tab"
                })
                .ghost()
                .on_click(cx.listener(move |view, _, window, cx| {
                    view.perform(
                        if overlay {
                            Builtin::NewOverlay
                        } else {
                            Builtin::NewTab
                        },
                        window,
                        cx,
                    );
                })),
            )
            .children((!overlay).then(|| {
                Button::new("split-right").label("Split").ghost().on_click(
                    cx.listener(|view, _, window, cx| {
                        view.perform(Builtin::SplitRight, window, cx)
                    }),
                )
            }))
            .child(
                Button::new(if overlay {
                    "hide-overlay"
                } else {
                    "show-overlay"
                })
                .label(if overlay { "Hide overlay" } else { "Overlay" })
                .ghost()
                .on_click(cx.listener(|view, _, window, cx| {
                    view.perform(Builtin::ToggleOverlay, window, cx)
                })),
            )
    }
}

impl Render for WorkspaceView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let active = self.active();
        let sidebar =
            div()
                .w(px(204.))
                .h_full()
                .flex_shrink_0()
                .flex()
                .flex_col()
                .bg(theme.sidebar)
                .border_r_1()
                .border_color(theme.border)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .h(px(42.))
                        .px_3()
                        .border_b_1()
                        .border_color(theme.border)
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("Workspaces"),
                        )
                        .child(Button::new("open-project").label("+").ghost().on_click(
                            cx.listener(|view, _, window, cx| {
                                view.perform(Builtin::OpenProject, window, cx)
                            }),
                        )),
                )
                .child(
                    div()
                        .id("workspace-list")
                        .min_h_0()
                        .flex_1()
                        .overflow_y_scroll()
                        .p_2()
                        .children(
                            self.layout
                                .iter()
                                .flat_map(|layout| &layout.tree.workspaces)
                                .map(|item| {
                                    let workspace = item.id;
                                    let selected =
                                        active.is_some_and(|active| active.id == workspace);
                                    div()
                                        .id(format!("workspace-{workspace}"))
                                        .w_full()
                                        .cursor_pointer()
                                        .rounded_sm()
                                        .px_3()
                                        .py_2()
                                        .when(selected, |row| row.bg(theme.accent))
                                        .hover(|style| style.bg(theme.accent))
                                        .child(div().text_sm().truncate().child(item.name.clone()))
                                        .child(
                                            div()
                                                .text_xs()
                                                .truncate()
                                                .text_color(theme.muted_foreground)
                                                .child(item.root.display().to_string()),
                                        )
                                        .children(self.workspace_activity(item, cx))
                                        .on_click(cx.listener(move |view, _, window, cx| {
                                            view.navigate(
                                                Request::Layout(LayoutAction::ActivateWorkspace {
                                                    workspace,
                                                }),
                                                window,
                                                cx,
                                            );
                                        }))
                                }),
                        ),
                )
                .child(
                    div().p_2().border_t_1().border_color(theme.border).child(
                        Button::new("open-palette")
                            .label(format!("Commands  {}", self.custom.palette_label))
                            .ghost()
                            .on_click(|_, window, cx| {
                                window.dispatch_action(Box::new(OpenPalette), cx)
                            }),
                    ),
                );
        let area = div()
            .relative()
            .min_w_0()
            .h_full()
            .flex_1()
            .flex()
            .flex_col()
            .children(active.map(|item| self.tab_bar(item, false, cx)))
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
                    .children(active.map(|item| {
                        if item.overlay_visible {
                            div()
                                .absolute()
                                .inset_0()
                                .m_2()
                                .rounded_md()
                                .border_1()
                                .border_color(theme.border)
                                .bg(theme.background)
                                .overflow_hidden()
                                .flex()
                                .flex_col()
                                .child(self.tab_bar(item, true, cx))
                                .child(div().flex_1().min_h_0().child(self.terminal_area(item, cx)))
                                .into_any_element()
                        } else {
                            self.terminal_area(item, cx)
                        }
                    }))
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
            .capture_key_down(cx.listener(Self::custom_key))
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
            .child(sidebar)
            .child(area)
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
