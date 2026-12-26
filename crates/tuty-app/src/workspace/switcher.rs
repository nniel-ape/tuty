//! The window owns the selection gesture and its visit history. The server
//! sees only the confirmed activation.
use super::{Origin, WorkspaceView};
use gpui_kit::{
    assets::IconName,
    component::{ActiveTheme, Icon, Sizable, WindowExt},
    prelude::FluentBuilder,
    *,
};
use std::time::Duration;
use tuty_protocol::{LayoutAction, Request, SurfaceId, Tab, TabId, Tree, WorkspaceId};

#[derive(Default)]
pub(super) struct History {
    workspaces: Vec<WorkspaceId>,
    tabs: Vec<TabId>,
    visits: Vec<SurfaceId>,
    position: usize,
    pending: Option<usize>,
}

impl History {
    pub(super) fn destination(&self, tree: &Tree, forward: bool) -> Option<(usize, SurfaceId)> {
        let current = tree.active_workspace().and_then(|w| w.focused());
        let valid = |i: &usize| {
            Some(self.visits[*i]) != current
                && tree.workspaces.iter().any(|w| {
                    w.tabs()
                        .any(|t| t.surfaces().any(|id| id == self.visits[*i]))
                })
        };
        let index = if forward {
            (self.position + 1..self.visits.len()).find(valid)
        } else {
            (0..self.position).rev().find(valid)
        }?;
        Some((index, self.visits[index]))
    }
    pub(super) fn expect_visit(&mut self, index: usize) {
        self.pending = Some(index);
    }
    fn record(&mut self, id: SurfaceId) {
        if self.visits.get(self.position) == Some(&id) {
            return;
        }
        if let Some(i) = self.pending.take()
            && self.visits.get(i) == Some(&id)
        {
            self.position = i;
            return;
        }
        self.visits.truncate(self.position + 1);
        self.visits.push(id);
        if self.visits.len() > 200 {
            self.visits.remove(0);
        }
        self.position = self.visits.len() - 1;
    }
    pub(super) fn observe(&mut self, tree: &Tree) {
        self.workspaces.retain(|&id| tree.workspace(id).is_some());
        self.tabs.retain(|id| {
            tree.workspaces
                .iter()
                .any(|w| w.tabs.iter().any(|t| t.id == *id))
        });
        if let Some(workspace) = tree.active_workspace() {
            remember(&mut self.workspaces, workspace.id);
            if let Some(tab) = workspace.visible_tab() {
                remember(&mut self.tabs, tab.id);
                self.record(tab.focus);
            }
        }
    }

    fn candidates(&self, tree: &Tree, origin: Origin, mode: Mode) -> Option<Vec<Target>> {
        match mode {
            Mode::Workspaces => Some(
                in_visit_order(&self.workspaces, tree.workspaces.iter().map(|w| w.id))
                    .map(Target::Workspace)
                    .collect(),
            ),
            Mode::Tabs | Mode::All => {
                let ids: Vec<_> = tree
                    .workspaces
                    .iter()
                    .filter(|w| matches!(mode, Mode::All) || Some(w.id) == origin.workspace)
                    .flat_map(|w| w.tabs.iter().map(|t| (t.id, w.id)))
                    .collect();
                let visited: Vec<_> = self
                    .tabs
                    .iter()
                    .copied()
                    .filter(|id| ids.iter().any(|(t, _)| t == id))
                    .collect();
                Some(
                    in_visit_order(&visited, ids.iter().map(|p| p.0))
                        .filter_map(|id| {
                            ids.iter().find(|p| p.0 == id).map(|p| Target::Tab(p.1, id))
                        })
                        .collect(),
                )
            }
        }
    }
}

fn remember<T: Copy + Eq>(history: &mut Vec<T>, id: T) {
    if history.first() != Some(&id) {
        history.retain(|item| *item != id);
        history.insert(0, id);
    }
}

fn in_visit_order<T: Copy + Eq>(
    history: &[T],
    displayed: impl Iterator<Item = T>,
) -> impl Iterator<Item = T> {
    history
        .iter()
        .copied()
        .chain(displayed.filter(|id| !history.contains(id)))
}

#[derive(Clone, Copy)]
enum Mode {
    All,
    Tabs,
    Workspaces,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    Workspace(WorkspaceId),
    Tab(WorkspaceId, TabId),
}

impl Target {
    fn tab(self, tree: &Tree, _origin: Origin) -> Option<&Tab> {
        let Self::Tab(workspace, id) = self else {
            return None;
        };
        let workspace = tree.workspace(workspace)?;
        workspace.tabs.iter().find(|tab| tab.id == id)
    }

    fn action(self, tree: &Tree, origin: Origin) -> Option<LayoutAction> {
        match self {
            Self::Workspace(workspace) => {
                tree.workspace(workspace)?;
                Some(LayoutAction::ActivateWorkspace { workspace })
            }
            Self::Tab(workspace, tab) => {
                self.tab(tree, origin)?;
                Some(LayoutAction::ActivateTab { workspace, tab })
            }
        }
    }
}

pub(super) struct Switcher {
    origin: Origin,
    mode: Mode,
    candidates: Vec<Target>,
    selected: usize,
    scroll: ScrollHandle,
}

impl Switcher {
    fn new(origin: Origin, mode: Mode, candidates: Vec<Target>, backwards: bool) -> Option<Self> {
        if candidates.is_empty()
            || (candidates.len() < 2 && (origin.tab.is_some() || !matches!(mode, Mode::All)))
        {
            return None;
        }
        let mut switcher = Self {
            origin,
            mode,
            candidates,
            selected: 0,
            scroll: ScrollHandle::new(),
        };
        if origin.tab.is_some() || !matches!(mode, Mode::All) || backwards {
            switcher.advance(backwards);
        }
        Some(switcher)
    }

    fn advance(&mut self, backwards: bool) {
        let count = self.candidates.len();
        self.selected = (self.selected + if backwards { count - 1 } else { 1 }) % count;
        self.scroll.scroll_to_item(self.selected);
    }

    fn reconcile(&mut self, origin: Origin, tree: &Tree) -> Option<()> {
        let selected = self.candidates[self.selected];
        if origin != self.origin || selected.action(tree, origin).is_none() {
            return None;
        }
        self.candidates
            .retain(|target| target.action(tree, origin).is_some());
        if self.candidates.len() < 2 && (origin.tab.is_some() || !matches!(self.mode, Mode::All)) {
            return None;
        }
        self.selected = self
            .candidates
            .iter()
            .position(|&target| target == selected)?;
        self.scroll.scroll_to_item(self.selected);
        Some(())
    }

    fn action(&self, tree: &Tree, origin: Origin) -> Option<LayoutAction> {
        let target = self.candidates[self.selected];
        if origin != self.origin
            || match target {
                Target::Workspace(id) => origin.workspace == Some(id),
                Target::Tab(_, id) => origin.tab == Some(id),
            }
        {
            return None;
        }
        target.action(tree, origin)
    }
}

impl WorkspaceView {
    pub(super) fn intercept_switcher_keys(window: &Window, cx: &mut Context<Self>) -> Subscription {
        let id = window.window_handle().window_id();
        let view = cx.weak_entity();
        // GPUI resolves bound actions before raw key listeners. While choosing,
        // suppress unrelated bindings as well as ordinary terminal input.
        cx.intercept_keystrokes(move |event, window, cx| {
            #[cfg(target_os = "macos")]
            if window.window_handle().window_id() == id
                && event.keystroke.modifiers.platform
                && event.keystroke.key == "w"
                && crate::termination::repeated_key()
            {
                cx.stop_propagation();
                return;
            }
            if window.window_handle().window_id() == id
                && !matches!(event.keystroke.key.as_str(), "tab" | "escape" | "control")
                && view
                    .upgrade()
                    .is_some_and(|view| view.read(cx).switcher.is_some())
            {
                cx.stop_propagation();
            }
        })
    }

    pub(super) fn switcher_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = &event.keystroke;
        let is_tab = key.key == "tab";
        if is_tab && !event.is_held {
            self.switcher_tab_held = false;
        }
        let chord =
            is_tab && key.modifiers.control && !key.modifiers.alt && !key.modifiers.function;
        if let Some(switcher) = &mut self.switcher {
            self.switcher_tab_held |= is_tab;
            if key.key == "escape" {
                self.dismiss_switcher(window, cx);
            } else if chord {
                switcher.advance(key.modifiers.shift);
                cx.notify();
            }
            return true;
        }
        // A canceled switcher still owns the press that opened it, even if
        // the candidate list shrank or Control was released before Tab.
        if is_tab && event.is_held && self.switcher_tab_held {
            return true;
        }
        if !chord
            || !self.connected
            || self.navigation.is_some()
            || self.drag.is_some()
            || self.dragged_tab(cx).is_some()
            || self.palette.is_some()
            || self.rename.is_some()
            || self.menu.is_some()
            || window.has_active_dialog(cx)
        {
            return false;
        }
        let Some(tree) = self.layout.as_ref().map(|layout| &layout.tree) else {
            return false;
        };
        let origin = self.origin();
        let mode = if key.modifiers.platform {
            Mode::Workspaces
        } else if crate::settings::installed(cx)
            && crate::settings::current(cx)
                .keybindings
                .current_workspace_only
        {
            Mode::Tabs
        } else {
            Mode::All
        };
        let Some(switcher) = self
            .switch_history
            .candidates(tree, origin, mode)
            .and_then(|candidates| Switcher::new(origin, mode, candidates, key.modifiers.shift))
        else {
            return false;
        };
        // A held Tab can still repeat after Escape or an external cancellation.
        if event.is_held {
            return true;
        }
        self.switcher = Some(switcher);
        self.switcher_tab_held = true;
        self.focus.focus(window, cx);
        cx.notify();
        true
    }

    pub(super) fn dismiss_switcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.switcher.take().is_some() {
            self.restore_focus(window, cx);
            cx.notify();
        }
    }

    pub(super) fn confirm_switcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(switcher) = self.switcher.take() else {
            return;
        };
        if let Some(action) = self
            .layout
            .as_ref()
            .and_then(|layout| switcher.action(&layout.tree, self.origin()))
        {
            self.navigate(Request::Layout(action), window, cx);
        } else {
            self.restore_focus(window, cx);
            cx.notify();
        }
    }

    pub(super) fn reconcile_switcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let origin = self.origin();
        if let (Some(switcher), Some(layout)) = (&mut self.switcher, &self.layout)
            && switcher.reconcile(origin, &layout.tree).is_none()
        {
            self.dismiss_switcher(window, cx);
        }
    }

    pub(super) fn switcher_element(
        &self,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<impl IntoElement> {
        let switcher = self.switcher.as_ref()?;
        let tree = &self.layout.as_ref()?.tree;
        let theme = cx.theme();
        let title = match switcher.mode {
            Mode::Tabs => "Tabs",
            Mode::All => "Recent Tabs",
            Mode::Workspaces => "Workspaces",
        };
        let row_height = (window.rem_size() * 1.8).max(px(32.));
        let list_height =
            (window.viewport_size().height - px(100.)).clamp(px(54.), row_height * 8.);
        let rows = switcher
            .candidates
            .iter()
            .enumerate()
            .filter_map(|(index, &target)| {
                let (id, name, path, icon) = match target {
                    Target::Workspace(id) => {
                        let workspace = tree.workspace(id)?;
                        (
                            format!("switch-workspace-{id}"),
                            self.effective_workspace_name(workspace).to_owned(),
                            Some(workspace.root.to_string_lossy().into_owned()),
                            IconName::Folder,
                        )
                    }
                    Target::Tab(workspace, id) => {
                        let tab = target.tab(tree, switcher.origin)?;
                        let icon = if tab.right.is_some() {
                            super::split::icon(tab)
                        } else {
                            IconName::SquareTerminal
                        };
                        (
                            format!("switch-tab-{id}"),
                            self.tab_title(tab, cx),
                            if matches!(switcher.mode, Mode::All) {
                                Some(
                                    self.effective_workspace_name(tree.workspace(workspace)?)
                                        .to_owned(),
                                )
                            } else {
                                None
                            },
                            icon,
                        )
                    }
                };
                let selected = index == switcher.selected;
                Some(
                    crate::hint(
                        id,
                        path.as_ref()
                            .map_or_else(|| name.clone(), |path| format!("{name}\n{path}")),
                    )
                    .test_support()
                    .role(Role::ListBoxOption)
                    .aria_label(name.clone())
                    .aria_description(path.as_deref().unwrap_or_default().to_owned())
                    .aria_selected(selected)
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .h(row_height)
                    .rounded_md()
                    .text_sm()
                    .when(selected, |row| row.bg(theme.list_active))
                    .child(
                        Icon::new(icon)
                            .small()
                            .flex_shrink_0()
                            .text_color(if selected {
                                theme.primary
                            } else {
                                theme.muted_foreground
                            }),
                    )
                    .child(div().min_w_0().flex_1().truncate().child(name))
                    .children(path.map(|path| {
                        div()
                            .max_w(relative(0.52))
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(path)
                    })),
                )
            });
        Some(
            div()
                .absolute()
                .inset_0()
                .px_3()
                .flex()
                .justify_center()
                .items_center()
                .bg(rgba(0x0000003b))
                .occlude()
                .child(
                    div()
                        .id("navigation-switcher")
                        .test_support()
                        .role(Role::Dialog)
                        .aria_label(title)
                        .w(px(480.))
                        .max_w_full()
                        .min_w_0()
                        .rounded_lg()
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.popover)
                        .text_color(theme.popover_foreground)
                        .shadow_lg()
                        .child(
                            div()
                                .px_3()
                                .py_2()
                                .border_b_1()
                                .border_color(theme.border)
                                .text_sm()
                                .child(title),
                        )
                        .child(
                            div().p_1().child(
                                div()
                                    .id("switcher-list")
                                    .role(Role::ListBox)
                                    .max_h(list_height)
                                    .overflow_y_scroll()
                                    .track_scroll(&switcher.scroll)
                                    .children(rows),
                            ),
                        )
                        .child(
                            div()
                                .px_3()
                                .py_2()
                                .border_t_1()
                                .border_color(theme.border)
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("Release Ctrl to switch · Esc to cancel"),
                        )
                        .with_animation(
                            "switcher-entrance",
                            Animation::new(Duration::from_millis(115)),
                            |panel, delta| panel.opacity(delta),
                        ),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn global_and_local_lists_follow_confirmed_visits() {
        use super::{History, Mode, Origin, Target};
        use tuty_protocol::{SurfaceId, Tab, TabId, Workspace};
        let [a, b] = [WorkspaceId::new(), WorkspaceId::new()];
        let mut tree = Tree {
            active: Some(a),
            workspaces: [a, b]
                .into_iter()
                .map(|id| {
                    let focus = SurfaceId::new();
                    let tab = Tab {
                        id: TabId::new(),
                        name: "same".into(),
                        automatic_title: false,
                        context: None,
                        left: focus,
                        right: None,
                        split_axis: Default::default(),
                        split_hidden: false,
                        focus,
                        ratio: 500,
                    };
                    Workspace {
                        id,
                        name: String::new(),
                        root: Default::default(),
                        active_tab: Some(tab.id),
                        tabs: vec![tab],
                        fullscreen_tools: vec![],
                        collapsed: None,
                    }
                })
                .collect(),
            ..Tree::default()
        };
        let mut history = History::default();
        for id in [a, b, a] {
            tree.active = Some(id);
            history.observe(&tree);
        }
        let origin = Origin::workspace(a);
        let all = history.candidates(&tree, origin, Mode::All).unwrap();
        assert!(
            matches!(all.as_slice(),[Target::Tab(first,_),Target::Tab(second,_)] if *first==a && *second==b)
        );
        assert_eq!(
            history.candidates(&tree, origin, Mode::Tabs).unwrap().len(),
            1
        );
    }
    #[test]
    fn visit_back_then_branch() {
        let mut history = super::History::default();
        let [a, b, c, d] = std::array::from_fn(|_| tuty_protocol::SurfaceId::new());
        for id in [a, b, c, a] {
            history.record(id);
        }
        history.expect_visit(2);
        history.record(c);
        assert_eq!(history.position, 2);
        history.expect_visit(1);
        history.record(b);
        history.record(d);
        assert_eq!(history.visits, [a, b, d]);
    }
    use crate::{
        settings::Startup,
        workspace::{
            WorkspaceView,
            connection::{Connection, Update},
        },
    };
    use gpui_kit::{
        AppContext, InputEvent, KeyDownEvent, KeyUpEvent, Keystroke, Modifiers, TestAppContext,
        VisualTestContext, base::Root, test::TestWindowExt,
    };
    use tuty_protocol::{Layout, Tree, WorkspaceId};

    #[gpui_kit::test]
    fn canceling_the_switcher_prevents_activation_on_release(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (connection, requests) = Connection::for_test();
        let workspaces = ["Alpha", "Beta"].map(|name| tuty_protocol::Workspace {
            id: WorkspaceId::new(),
            name: name.into(),
            root: name.into(),
            tabs: vec![],
            fullscreen_tools: vec![],
            active_tab: None,
            collapsed: None,
        });
        let active = workspaces[0].id;
        let mut workspace_view = None;
        let window = cx.add_window(|window, cx| {
            Startup::for_test().install(window, cx);
            let view = cx.new(|cx| {
                WorkspaceView::with_connection(Default::default(), connection, window, cx)
            });
            workspace_view = Some(view.clone());
            Root::new(view, window, cx)
        });
        let view = workspace_view.unwrap();
        cx.update(|cx| {
            window
                .update(cx, |_, window, cx| {
                    window.activate_window();
                    view.update(cx, |view, cx| {
                        view.apply(
                            Update {
                                connected: Some(true),
                                layout: Some(Layout {
                                    tree: Tree {
                                        active: Some(active),
                                        workspaces: workspaces.into(),
                                        ..Tree::default()
                                    },
                                    surfaces: vec![],
                                    activity: Default::default(),
                                    activity_revision: 0,
                                    sidebar_reveal: None,
                                    undoable_close: None,
                                    recent_close: None,
                                    recent_tab: None,
                                }),
                                ..Update::default()
                            },
                            window,
                            cx,
                        )
                    });
                })
                .unwrap()
        });
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.simulate_modifiers_change(Modifiers {
            control: true,
            platform: true,
            ..Modifiers::default()
        });
        cx.simulate_keystrokes("ctrl-cmd-tab");
        cx.read(|cx| assert!(view.read(cx).switcher.is_some()));
        cx.simulate_keystrokes("escape");
        cx.simulate_event(KeyDownEvent {
            keystroke: Keystroke::parse("ctrl-cmd-tab").unwrap(),
            is_held: true,
            prefer_character_input: false,
        });
        cx.read(|cx| assert!(view.read(cx).switcher.is_none()));
        cx.simulate_keystrokes("ctrl-cmd-tab");
        cx.read(|cx| assert!(view.read(cx).switcher.is_some()));
        cx.deactivate_window();
        cx.read(|cx| assert!(view.read(cx).switcher.is_none()));
        cx.simulate_modifiers_change(Modifiers::default());
        cx.read(|cx| assert!(view.read(cx).switcher.is_none()));
        assert!(requests.try_recv().is_err());

        let keystroke = Keystroke::parse("ctrl-cmd-tab").unwrap();
        let key_down = |is_held| KeyDownEvent {
            keystroke: keystroke.clone(),
            is_held,
            prefer_character_input: false,
        };
        cx.simulate_event(key_down(false));
        cx.read(|cx| assert!(view.read(cx).switcher.is_some()));
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                let mut layout = view.layout.clone().unwrap();
                layout
                    .tree
                    .workspaces
                    .retain(|workspace| workspace.id == active);
                view.apply(
                    Update {
                        layout: Some(layout),
                        ..Update::default()
                    },
                    window,
                    cx,
                );
                assert!(view.switcher.is_none());
            });
            window.render_frame(cx);
            let repeat = window.dispatch_event(key_down(true).to_platform_input(), cx);
            assert!(
                !repeat.propagate,
                "the canceled gesture still owns the repeated key"
            );
            window.dispatch_event(
                KeyUpEvent {
                    keystroke: keystroke.clone(),
                }
                .to_platform_input(),
                cx,
            );
            let fresh_press = window.dispatch_event(key_down(false).to_platform_input(), cx);
            assert!(
                fresh_press.propagate,
                "a fresh press with one choice passes through"
            );
        });
    }
}
