//! Workspace and tab navigation.
use super::{
    Builtin, Divider, DividerDrag, LayoutAction, Origin, Request, TabDrag, WorkspaceView,
    menus::MenuFor,
};
use crate::settings;
use gpui_kit::{
    assets::IconName,
    component::{
        ActiveTheme, Disableable, Icon, Sizable,
        menu::{ContextMenuExt, DropdownMenu},
        scroll::ScrollableElement,
    },
    prelude::FluentBuilder,
    *,
};
use tuty_protocol::{Activity, AgentState, Progress, SurfaceId, Tab, Workspace, WorkspaceId};

const LIST_PADDING: f32 = 8.;
const TAB_INDENT: f32 = 19.;
const TAB_LEFT: f32 = 8.;
const TAB_RIGHT: f32 = 4.;
const ICON_SIZE: f32 = 16.;
const GAP: f32 = 5.;

// Keep the full hit target. A 13 px outline leaves a 9 px fill, or two
// 3 px fills separated by the divider and a pixel of space on either side.
const OUTLINE_INSET: f32 = 1.5;
const FILL_LENGTH: f32 = ICON_SIZE - 2. * (OUTLINE_INSET + 2.);

fn agent_fill(
    color: Hsla,
    motion: settings::agents::Motion,
    surface: SurfaceId,
    vertical: bool,
) -> AnyElement {
    use settings::agents::Motion;
    use std::{
        hash::{DefaultHasher, Hash, Hasher},
        time::Duration,
    };
    let fill = div().size_full().rounded(px(1.)).bg(color);
    if motion == Motion::None {
        return fill.into_any_element();
    }
    // Stagger panes by stable identity, including after scrolling back into view.
    let mut hash = DefaultHasher::new();
    surface.hash(&mut hash);
    let offset = (hash.finish() % 1200) as f32 / 1200.;
    let period = if motion == Motion::Sweep { 1200 } else { 2000 };
    fill.with_animation(
        "agent-motion",
        Animation::new(Duration::from_millis(period)).repeat(),
        move |fill, phase| {
            let phase = (phase + offset).fract();
            if motion == Motion::Pulse {
                return fill.opacity(0.78 + 0.22 * (phase * std::f32::consts::TAU).cos());
            }
            let band = 3.;
            let pos = px((FILL_LENGTH + band) * phase - band);
            let light = div().absolute().rounded(px(1.)).bg(rgba(0xffffff99));
            fill.relative().overflow_hidden().child(if vertical {
                light.top(pos).left_0().h(px(band)).w_full()
            } else {
                light.left(pos).top_0().w(px(band)).h_full()
            })
        },
    )
    .into_any_element()
}

enum TabTitle {
    Single(String),
    Pair([(SurfaceId, String); 2]),
}

impl TabTitle {
    fn resolve(tab: &Tab, title: impl Fn(SurfaceId) -> String) -> Self {
        if !tab.automatic_title {
            return Self::Single(tab.name.clone());
        }
        let first = title(tab.left);
        if let Some(right) = tab.right {
            let second = title(right);
            if first != second {
                return Self::Pair([(tab.left, first), (right, second)]);
            }
        }
        Self::Single(first)
    }

    fn compact(&self) -> String {
        match self {
            Self::Single(name) => name.clone(),
            Self::Pair([(_, a), (_, b)]) => format!("{a} │ {b}"),
        }
    }
}

impl WorkspaceView {
    fn titles_for_tab(&self, tab: &Tab, cx: &App) -> TabTitle {
        TabTitle::resolve(tab, |surface| self.surface_title(tab, surface, cx))
    }

    pub(super) fn surface_title(&self, tab: &Tab, surface: SurfaceId, cx: &App) -> String {
        if let Some(instance) = self.extensions.get(&surface) {
            return instance.title(cx);
        }
        let info = self.layout.as_ref().and_then(|l| l.surface(surface));
        if let Some(extension) = info.and_then(|s| s.extension.as_ref()) {
            return extension.title.clone();
        }
        // Metadata follows hidden terminals too. Keep using it while the
        // display stream reconnects, including explicit title resets.
        let title = info
            .and_then(|s| s.session)
            .and_then(|id| self.titles.get(&id))
            .map(String::as_str)
            .or_else(|| self.panes.get(&surface)?.view.read(cx).title())
            .filter(|title| !title.is_empty());
        let Some(title) = title else {
            return tab.name.clone();
        };
        let agent = self.activity(surface).and_then(|a| a.agent.as_ref());
        settings::current(cx)
            .agents
            .display_title(title, agent)
            .to_owned()
    }

    pub(super) fn tab_title(&self, tab: &Tab, cx: &App) -> String {
        self.titles_for_tab(tab, cx).compact()
    }

    pub(super) fn sidebar_allowed(&self, window: &Window) -> bool {
        window.viewport_size().width >= px(350.)
    }

    /// The title bar and workspace must project the same width, including
    /// the live drag preview and the point where it snaps shut.
    pub(super) fn sidebar_extent(&self, window: &Window) -> Option<Pixels> {
        if self.sidebar_hidden || !self.sidebar_allowed(window) {
            return None;
        }
        let width = match self.divider_preview() {
            Some(Divider::Sidebar { width }) => width,
            _ => self.sidebar_width,
        };
        (width > 0.).then(|| px(width).min(window.viewport_size().width - px(200.)))
    }

    pub(super) fn set_expanded(&mut self, id: WorkspaceId, expanded: bool, cx: &mut Context<Self>) {
        self.pending_fold = None;
        self.action(
            LayoutAction::SetWorkspaceCollapsed {
                workspace: id,
                collapsed: !expanded,
            },
            cx,
        );
    }

    pub(super) fn workspace_expanded(&self, workspace: &Workspace) -> bool {
        self.rename.as_ref().is_some_and(|rename| {
            rename.target.workspace == Some(workspace.id) && rename.target.tab.is_some()
        }) || !workspace
            .collapsed
            .unwrap_or_else(|| !self.visited_workspaces.contains(&workspace.id))
    }

    pub(super) fn reveal_active(&self) {
        self.reveal(self.origin());
    }

    /// The scroll handle addresses direct children. A tab and its status lines
    /// form one row so progress updates cannot change the index of a later tab.
    pub(super) fn reveal(&self, target: Origin) {
        let Some(layout) = &self.layout else { return };
        let mut index = 0;
        for workspace in &layout.tree.workspaces {
            let expanded = self.workspace_expanded(workspace);
            if Some(workspace.id) == target.workspace {
                if expanded
                    && let Some(i) = workspace
                        .tabs
                        .iter()
                        .position(|tab| Some(tab.id) == target.tab)
                    && (i != 0 || self.sidebar_scroll.top_item() <= index)
                {
                    index += i + 1;
                }
                self.sidebar_scroll.scroll_to_item(index);
                return;
            }
            index += 1 + if expanded { workspace.tabs.len() } else { 0 };
        }
    }

    pub(super) fn sidebar(
        &self,
        width: Pixels,
        show_actions: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let theme = cx.theme();
        let mut rows = Vec::new();
        if let Some(layout) = &self.layout {
            for workspace in &layout.tree.workspaces {
                let active = Some(workspace.id) == layout.tree.active;
                rows.push(self.workspace_row(workspace, active, cx).into_any_element());
                if self.workspace_expanded(workspace) {
                    for tab in &workspace.tabs {
                        let source = TabDrag {
                            workspace: workspace.id,
                            tab: tab.id,
                        };
                        let selected = active && workspace.active_tab == Some(tab.id);
                        rows.push(self.tab_row(
                            source,
                            tab,
                            selected,
                            width - px(1. + 2. * LIST_PADDING),
                            window,
                            cx,
                        ));
                    }
                }
            }
        }
        let menu = self.menu_for(MenuFor::Window, self.origin(), cx);
        div()
            .relative()
            .w(width)
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .bg(theme.sidebar)
            .text_color(theme.sidebar_foreground)
            .border_r_1()
            .border_color(theme.sidebar_border)
            .child(
                div()
                    .id("workspace-list")
                    .test_support()
                    .role(Role::Tree)
                    .aria_label("Workspaces")
                    .min_h_0()
                    .flex_1()
                    .overflow_y_scroll()
                    .track_scroll(&self.sidebar_scroll)
                    .px(px(LIST_PADDING))
                    .py_1()
                    .children(rows)
                    .vertical_scrollbar(&self.sidebar_scroll)
                    .context_menu(menu)
                    .occlude(true),
            )
            .children(show_actions.then(|| {
                self.sidebar_actions(cx)
                    .py(px(4.))
                    .border_t_1()
                    .border_color(theme.sidebar_border)
            }))
            .child(
                self.hint(
                    "sidebar-divider",
                    "Drag to resize. Drag to the left edge to hide the sidebar.",
                )
                .test_support()
                .role(Role::Splitter)
                .aria_label("Sidebar width")
                .absolute()
                .right_0()
                .top_0()
                .bottom_0()
                .w(px(4.))
                .cursor_col_resize()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, event: &MouseDownEvent, _, cx| {
                        let width = f32::from(width);
                        view.drag = Some(DividerDrag::new(Divider::Sidebar { width }, event));
                        cx.notify();
                        cx.stop_propagation();
                    }),
                ),
            )
    }

    pub(super) fn sidebar_actions(
        &self,
        cx: &Context<Self>,
    ) -> impl Styled + ParentElement + IntoElement + use<> {
        let opts = &settings::current(cx).interface;
        div()
            .id("sidebar-actions")
            .test_support()
            .role(Role::Group)
            .aria_label("Workspace actions")
            .flex()
            .items_center()
            .gap(px(4.))
            .px(px(4.))
            .flex_shrink_0()
            .children(opts.new_workspace.then(|| {
                self.tool(
                    "open-project",
                    IconName::FolderPlus,
                    "Open Workspace…",
                    Builtin::OpenProject,
                    cx,
                )
            }))
            .children(opts.new_tab.then(|| {
                self.hint("hint-new-tab", "New terminal options").child(
                    super::icon_button("new-tab")
                        .icon(Icon::new(IconName::Plus))
                        .accessibility_label("New terminal options")
                        .disabled(!self.available(Builtin::NewTab, cx))
                        .dropdown_menu_with_anchor(
                            Anchor::BottomLeft,
                            self.menu_for(MenuFor::New, self.origin(), cx),
                        ),
                )
            }))
            .child(div().flex_1())
            .child(self.tool(
                "open-settings",
                IconName::Settings,
                "Settings…",
                Builtin::Settings,
                cx,
            ))
    }

    fn workspace_row(
        &self,
        item: &Workspace,
        active: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let workspace = item.id;
        let prefs = settings::current(cx);
        let style = &prefs.appearance;
        let height = px(f32::from(style.row_height.max(style.sidebar_size + 6)));
        let expanded = self.workspace_expanded(item);
        let target = Origin::workspace(workspace);
        let editing = self
            .rename
            .as_ref()
            .is_some_and(|edit| edit.target == target);
        let selected = active && (!expanded || item.active_tab.is_none());
        let fold = if expanded {
            "Collapse Workspace"
        } else {
            "Expand Workspace"
        };
        let group = format!("workspace-row-{workspace}");
        let mut waiting = 0;
        let mut failed = 0;
        let mut notifications = 0;
        let agents = &prefs.agents;
        if !expanded && !editing {
            for activity in item
                .tabs()
                .flat_map(Tab::surfaces)
                .filter_map(|s| self.activity(s))
            {
                // A notification on an already flagged pane adds no second count.
                match activity
                    .agent
                    .as_ref()
                    .map(|agent| agent.state)
                    .filter(|&state| agents.show && agents.indicator(state, theme).is_some())
                {
                    Some(AgentState::Waiting) => waiting += 1,
                    Some(AgentState::Failed) => failed += 1,
                    _ if prefs.interface.activity && activity.notification.is_some() => {
                        notifications += 1
                    }
                    _ => {}
                }
            }
        }
        let attention = waiting + failed + notifications;
        let config = self.project_config(item.id);
        let display_name = self.effective_workspace_name(item).to_owned();
        let project_color = config.and_then(|config| config.workspace.color());
        let project_icon = config
            .and_then(|config| config.workspace.icon)
            .map(|icon| icon.icon());
        let hint = format!("{}\n{}", display_name, item.root.display());
        div()
            .id(group.clone())
            .group(group.clone())
            .mt_1()
            .flex()
            .items_center()
            .rounded_md()
            .min_w_0()
            .h(height)
            .when(selected, |d| d.bg(theme.sidebar_accent))
            .when(self.menu_row() == Some(target), |d| d.bg(theme.list_hover))
            .when(!selected, |d| d.hover(|style| style.bg(theme.list_hover)))
            .child(
                self.hint(format!("hint-expand-{workspace}"), fold).child(
                    super::icon_button(format!("expand-{workspace}"))
                        .icon(Icon::new(if expanded {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        }))
                        .accessibility_label(fold)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.set_expanded(workspace, !expanded, cx)
                        })),
                ),
            )
            .children(prefs.interface.workspace_icons.then(|| {
                self.hint(format!("workspace-icon-{workspace}"), fold)
                    .flex_shrink_0()
                    .cursor_pointer()
                    .mr_1()
                    .text_color(if active {
                        theme.primary
                    } else {
                        theme.muted_foreground
                    })
                    .child(
                        Icon::new(project_icon.unwrap_or(IconName::LayoutGrid))
                            .with_size(px(ICON_SIZE))
                            .when_some(project_color, |icon, color| icon.text_color(color)),
                    )
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.set_expanded(workspace, !expanded, cx)
                    }))
            }))
            .children(editing.then(|| self.rename_field(cx)))
            .children((!editing).then(|| {
                self.hint(format!("workspace-{workspace}"), hint)
                    .test_support()
                    .role(Role::TreeItem)
                    .aria_label(display_name.clone())
                    .aria_selected(selected)
                    .aria_expanded(expanded)
                    .min_w_0()
                    .flex_1()
                    .h_full()
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .child(
                        div()
                            .truncate()
                            .min_w_0()
                            .text_size(px(f32::from(style.sidebar_size)))
                            .font_weight(if style.bold {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .child(display_name.clone()),
                    )
                    .on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default())
                    .on_click(cx.listener(move |view, event: &ClickEvent, window, cx| {
                        if event.click_count() == 2 {
                            view.start_rename(target, window, cx);
                        } else if active {
                            if settings::current(cx).general.click_to_expand {
                                // Only the name competes with double-click rename.
                                // The disclosure button and folder icon act immediately.
                                view.pending_fold = Some(cx.spawn(async move |view, cx| {
                                    cx.background_executor()
                                        .timer(std::time::Duration::from_millis(350))
                                        .await;
                                    let _ = view.update(cx, |view, cx| {
                                        if view.origin().workspace == Some(workspace)
                                            && view.active().is_some_and(|item| {
                                                view.workspace_expanded(item) == expanded
                                            })
                                        {
                                            view.set_expanded(workspace, !expanded, cx);
                                        }
                                    });
                                }));
                            }
                            view.restore_focus(window, cx);
                        } else {
                            view.navigate(
                                Request::Layout(LayoutAction::ActivateWorkspace { workspace }),
                                window,
                                cx,
                            );
                        }
                    }))
            }))
            .children((attention > 0).then(|| {
                let summary = [
                    (waiting, "waiting"),
                    (failed, "failed"),
                    (notifications, "with notifications"),
                ]
                .into_iter()
                .filter(|(count, _)| *count > 0)
                .map(|(count, label)| format!("{count} {label}"))
                .collect::<Vec<_>>()
                .join(" · ");
                let state = if failed > 0 {
                    AgentState::Failed
                } else {
                    AgentState::Waiting
                };
                let color = agents
                    .indicator(state, theme)
                    .filter(|_| waiting + failed > 0)
                    .map_or_else(|| settings::notification_text(theme), |(_, color)| color);
                let summary = SharedString::from(summary);
                div()
                    .id(format!("notifications-{workspace}"))
                    .test_support()
                    .role(Role::Label)
                    .aria_label(summary.clone())
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_size(px(f32::from(
                        prefs
                            .appearance
                            .sidebar_size
                            .saturating_sub(2)
                            .clamp(10, 15),
                    )))
                    .text_color(theme.muted_foreground)
                    .child(
                        Icon::new(IconName::BellDot)
                            .with_size(px(12.))
                            .text_color(color),
                    )
                    .child(attention.to_string())
                    .child(self.hint(summary.clone(), summary).absolute().inset_0())
            }))
            .children((!editing && prefs.interface.new_tab).then(|| {
                self.hint(
                    format!("hint-new-tab-{workspace}"),
                    format!("New Terminal Tab in {}", item.name),
                )
                .invisible()
                .group_hover(group, |this| this.visible())
                .child(
                    super::icon_button(format!("new-tab-{workspace}"))
                        .icon(Icon::new(IconName::Plus))
                        .accessibility_label(format!("New Terminal Tab in {}", item.name))
                        .disabled(!self.available_at(Builtin::NewTab, target, cx))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.perform_at(Builtin::NewTab, target, window, cx);
                        })),
                )
            }))
            .context_menu(self.menu_for(MenuFor::Workspace, target, cx))
            .occlude(true)
    }

    pub(super) fn activity(&self, surface: tuty_protocol::SurfaceId) -> Option<&Activity> {
        let layout = self.layout.as_ref()?;
        layout.activity.get(&layout.surface(surface)?.session?)
    }

    pub(super) fn clear_agent(
        &mut self,
        id: tuty_protocol::SessionId,
        mode: settings::agents::Clear,
        cx: &mut Context<Self>,
    ) {
        if mode != settings::agents::Clear::Manual && settings::current(cx).agents.clear != mode {
            return;
        }
        if let Some(old) = self
            .layout
            .as_ref()
            .and_then(|l| l.activity.get(&id))
            .and_then(|a| a.agent.clone())
            && old.state == AgentState::Completed
        {
            let mut agent = old.clone();
            agent.state = AgentState::Idle;
            self.request(
                Request::Activity {
                    id,
                    update: tuty_protocol::ActivityUpdate::AgentStatus {
                        agent,
                        expected: Some(old),
                    },
                },
                cx,
            )
        }
    }

    fn tab_icon(&self, tab: &Tab, exited: bool, selected: bool, cx: &Context<Self>) -> Option<Div> {
        let prefs = settings::current(cx);
        let agents = &prefs.agents;
        let split = tab.right.is_some();
        let show_icon = prefs.interface.session_icons || exited;
        if !show_icon && !agents.show {
            return None;
        }
        let frame = div()
            .size(px(ICON_SIZE))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center();
        let outline = cx.theme().muted_foreground;
        struct Pane {
            surface: tuty_protocol::SurfaceId,
            state: AgentState,
            label: String,
            color: Option<Hsla>,
        }
        let panes = tab
            .surfaces()
            .map(|surface| {
                let agent = self
                    .activity(surface)
                    .and_then(|a| a.agent.as_ref())
                    .filter(|_| agents.show);
                let state = agent.map_or(AgentState::Idle, |a| a.state);
                let indicator = agents.indicator(state, cx.theme());
                let mut label = pane_label(tab, surface).to_owned();
                if let Some((name, _)) = indicator {
                    label.push_str(agent.and_then(|a| a.name.as_deref()).unwrap_or("Agent"));
                    label.push_str(" · ");
                    label.push_str(name);
                    if let Some(reason) = agent.and_then(|a| a.reason.as_deref()) {
                        label.push_str(" · ");
                        label.push_str(reason);
                    }
                } else if agents.show
                    && state == AgentState::Idle
                    && self.extension_icon(surface).is_none()
                {
                    label.push_str("Idle");
                } else {
                    label.push_str("Pane");
                }
                Pane {
                    surface,
                    state,
                    label,
                    color: indicator.map(|(_, color)| color),
                }
            })
            .collect::<Vec<_>>();
        if panes.iter().all(|pane| pane.color.is_none()) {
            if !show_icon {
                // Keep the title aligned when a visible status arrives.
                return Some(frame);
            }
            if !split {
                let icon = if exited {
                    IconName::CircleStop
                } else {
                    self.extension_icon(tab.focus)
                        .unwrap_or(IconName::SquareTerminal)
                };
                return Some(
                    frame.child(
                        Icon::new(icon)
                            .with_size(px(ICON_SIZE))
                            .text_color(if selected {
                                cx.theme().primary
                            } else {
                                outline
                            }),
                    ),
                );
            }
        }
        let stacked = split && tab.split_axis == tuty_protocol::SplitAxis::Horizontal;
        let hint: SharedString = panes
            .iter()
            .map(|pane| pane.label.as_str())
            .collect::<Vec<_>>()
            .join("\n")
            .into();
        let reduce_motion = cx.reduce_motion();
        Some(
            frame
                .when(stacked, |d| d.flex_col())
                .child(
                    // GPUI retains an open tooltip by element ID. Key only the
                    // outline by both labels so a change dismisses the old hint
                    // without resetting the pane buttons or their animations.
                    self.hint(hint.clone(), hint)
                        .absolute()
                        .top(px(OUTLINE_INSET))
                        .left(px(OUTLINE_INSET))
                        .size(px(ICON_SIZE - 2. * OUTLINE_INSET))
                        .rounded(px(3.))
                        .border_1()
                        .border_color(outline),
                )
                .when(split, |d| {
                    let divider = div().absolute().bg(outline);
                    d.child(if stacked {
                        divider
                            .left(px(OUTLINE_INSET))
                            .top(px(7.5))
                            .w(px(13.))
                            .h(px(1.))
                    } else {
                        divider
                            .top(px(OUTLINE_INSET))
                            .left(px(7.5))
                            .h(px(13.))
                            .w(px(1.))
                    })
                })
                .children(panes.into_iter().map(
                    |Pane {
                         surface,
                         state,
                         label,
                         color,
                     }| {
                        let session = self
                            .layout
                            .as_ref()
                            .and_then(|l| l.surface(surface)?.session);
                        div()
                            .id(format!("agent-{surface}"))
                            .test_support()
                            .role(Role::Button)
                            .aria_label(label)
                            .cursor_pointer()
                            .flex_1()
                            .when(stacked, |d| d.w_full())
                            .when(!stacked, |d| d.h_full())
                            .p(px(OUTLINE_INSET + 2.))
                            .when(split, |d| match (stacked, surface == tab.left) {
                                (true, true) => d.pb(px(1.5)),
                                (true, false) => d.pt(px(1.5)),
                                (false, true) => d.pr(px(1.5)),
                                (false, false) => d.pl(px(1.5)),
                            })
                            .when_some(color, |d, color| {
                                d.child(agent_fill(
                                    color,
                                    agents.motion(state, reduce_motion),
                                    surface,
                                    split && !stacked,
                                ))
                            })
                            .on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default())
                            .on_click(cx.listener(move |v, _, w, cx| {
                                cx.stop_propagation();
                                if color.is_some()
                                    && let Some(id) = session
                                {
                                    v.clear_agent(id, settings::agents::Clear::Manual, cx);
                                }
                                v.navigate(Request::Layout(LayoutAction::Focus { surface }), w, cx);
                            }))
                    },
                )),
        )
    }

    fn tab_activity(&self, tab: &Tab, cx: &Context<Self>) -> Vec<AnyElement> {
        let theme = cx.theme();
        let prefs = settings::current(cx);
        tab.surfaces()
            .filter_map(|surface| {
                let activity = self.activity(surface)?;
                let message = activity.notification.as_ref().or(activity.status.as_ref());
                let alert = activity.notification.is_some();
                let progress = activity.progress;
                let percent = progress.and_then(Progress::percent);
                let (color, icon) = match progress {
                    Some(Progress::Paused { .. }) => (theme.warning, Some(IconName::Pause)),
                    Some(Progress::Error { .. }) => (theme.danger, Some(IconName::TriangleAlert)),
                    _ => (theme.primary, None),
                };
                if message.is_none() && progress.is_none() {
                    return None;
                }
                let side = pane_label(tab, surface);
                let text = message.map_or_else(
                    || side.trim_end_matches(" · ").to_owned(),
                    |message| format!("{side}{message}"),
                );
                let title = format!("{side}{}", activity_detail(activity));
                Some(
                    self.hint(format!("activity-{surface}"), title.clone())
                        .test_support()
                        .role(Role::Status)
                        .aria_label(title)
                        .pl(px(23.))
                        .pr(px(8.))
                        .pb_1()
                        .min_w_0()
                        .text_size(px(f32::from(
                            prefs
                                .appearance
                                .sidebar_size
                                .saturating_sub(2)
                                .clamp(10, 15),
                        )))
                        .text_color(if alert {
                            settings::notification_text(theme)
                        } else {
                            theme.muted_foreground
                        })
                        .children(
                            (!text.is_empty() || percent.is_some() || icon.is_some()).then(|| {
                                div()
                                    .min_w_0()
                                    .flex()
                                    .gap_1()
                                    .items_center()
                                    .children(alert.then(|| {
                                        Icon::new(IconName::BellDot)
                                            .with_size(px(12.))
                                            .flex_shrink_0()
                                    }))
                                    .child(div().truncate().min_w_0().flex_1().child(text))
                                    .children(icon.map(|icon| {
                                        Icon::new(icon).with_size(px(12.)).text_color(color)
                                    }))
                                    .children(
                                        percent
                                            .map(|p| div().flex_shrink_0().child(format!("{p}%"))),
                                    )
                            }),
                        )
                        .children(
                            progress.map(|progress| progress_bar(progress, color, theme.border)),
                        )
                        .into_any_element(),
                )
            })
            .collect()
    }

    pub(super) fn tab_hint(
        &self,
        title: &str,
        tab: &Tab,
        pair: Option<&[(SurfaceId, String); 2]>,
    ) -> String {
        let mut lines = Vec::new();
        if let Some(pair) = pair {
            for (surface, name) in pair {
                lines.push(format!("{}{name}", pane_label(tab, *surface)));
            }
        } else {
            lines.push(title.to_owned());
        }
        if let Some(layout) = &self.layout {
            for surface in tab.surfaces() {
                if let Some(info) = layout.surface(surface) {
                    lines.push(format!(
                        "{}{}",
                        pane_label(tab, surface),
                        info.directory.display()
                    ));
                }
            }
        }
        lines.join("\n")
    }

    fn tab_row(
        &self,
        source: TabDrag,
        tab: &Tab,
        selected: bool,
        width: Pixels,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let prefs = settings::current(cx);
        let style = &prefs.appearance;
        let target = self.tab_origin(source, tab.focus);
        let id = tab.id;
        let titles = self.titles_for_tab(tab, cx);
        let height = px(f32::from(style.row_height.max(style.sidebar_size + 6)));
        if self
            .rename
            .as_ref()
            .is_some_and(|edit| edit.target.tab == Some(id))
        {
            return div()
                .min_w_0()
                .ml(px(TAB_INDENT))
                .my_0p5()
                .child(
                    div()
                        .h(height)
                        .flex()
                        .items_center()
                        .child(self.rename_field(cx)),
                )
                .when(prefs.interface.activity, |d| {
                    d.children(self.tab_activity(tab, cx))
                })
                .into_any_element();
        }
        let group = format!("tab-row-{id}");
        let title = titles.compact();
        let hint = self.tab_hint(
            &title,
            tab,
            match &titles {
                TabTitle::Pair(pair) => Some(pair),
                _ => None,
            },
        );
        let hint = SharedString::from(hint);
        let menu = self.menu_row().is_some_and(|target| target.tab == Some(id));
        let exited = tab.surfaces().any(|surface| {
            self.panes
                .get(&surface)
                .is_some_and(|pane| pane.view.read(cx).exited())
        });
        let action = if tab.surfaces().any(|s| self.extension_icon(s).is_some()) {
            "Close tab"
        } else if tab.right.is_some() {
            "Close tab and stop both sessions"
        } else if exited || target.session.is_none() {
            "Close tab"
        } else {
            "Close tab and stop the session"
        };
        let icon = self.tab_icon(tab, exited, selected, cx);
        let pending: usize = tab
            .surfaces()
            .filter_map(|surface| self.layout.as_ref()?.surface(surface)?.pending_messages)
            .sum();
        let badge_width = match pending {
            0 => 0.,
            1..=9 => 18.,
            10..=99 => 24.,
            _ => 32.,
        };
        let size = px(f32::from(style.sidebar_size));
        let (label, height) = match titles {
            TabTitle::Single(name) => (
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(size)
                    .when(selected, |d| d.font_weight(FontWeight::MEDIUM))
                    .child(name),
                height,
            ),
            TabTitle::Pair(pair) => {
                let available = width
                    - px(TAB_INDENT + TAB_LEFT + TAB_RIGHT + super::ICON_BUTTON_SIZE)
                    - px(if pending > 0 { badge_width + GAP } else { 0. })
                    - px(if icon.is_some() { ICON_SIZE + GAP } else { 0. });
                let (label, minimum) = split_label(pair, target, available, size, window, cx);
                (label, height.max(minimum))
            }
        };
        // Only the tooltip changes identity when titles or pane sides change.
        // Keep the clickable labels and their measured layout intact.
        let label = label.child(self.hint(hint.clone(), hint).absolute().inset_0());
        let row =
            self.tab_drag_source(source, title.clone(), cx)
                .ml(px(TAB_INDENT))
                .my_0p5()
                .group(group.clone())
                .rounded_md()
                .when(selected, |d| d.bg(theme.sidebar_accent))
                .when(menu && !selected, |d| d.bg(theme.list_hover))
                .when(!selected && !menu, |d| {
                    d.hover(|style| style.bg(theme.list_hover))
                })
                .when(self.dragged_tab(cx) == Some(source), |d| d.opacity(0.55))
                .on_aux_click(cx.listener(move |view, event: &ClickEvent, window, cx| {
                    if matches!(event, ClickEvent::Mouse(e) if e.up.button == MouseButton::Middle) {
                        view.perform_at(Builtin::CloseTab, target, window, cx);
                        cx.stop_propagation();
                    }
                }))
                .child(
                    div()
                        .flex()
                        .min_w_0()
                        .items_center()
                        .h(height)
                        .pl(px(TAB_LEFT))
                        .pr(px(TAB_RIGHT))
                        .child(
                            div()
                                .id(format!("tab-{id}"))
                                .test_support()
                                .role(Role::TreeItem)
                                .aria_selected(selected)
                                .aria_label(title.clone())
                                .cursor_pointer()
                                .min_w_0()
                                .h_full()
                                .flex()
                                .gap(px(GAP))
                                .children(icon)
                                .items_center()
                                .flex_1()
                                .child(label)
                                .children((pending > 0).then(|| {
                                    let hint = format!(
                                        "{pending} pending message{}",
                                        if pending == 1 { "" } else { "s" }
                                    );
                                    div()
                                        .id(format!("tab-mail-{id}"))
                                        .test_support()
                                        .role(Role::Status)
                                        .aria_label(hint.clone())
                                        .w(px(badge_width))
                                        .flex_shrink_0()
                                        .rounded_full()
                                        .text_center()
                                        .text_size(px(11.))
                                        .line_height(px(16.))
                                        .bg(theme.sidebar_foreground.opacity(0.10))
                                        .text_color(theme.sidebar_foreground)
                                        .child(pending.to_string())
                                        .child(self.hint(hint.clone(), hint).absolute().inset_0())
                                }))
                                .on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default())
                                .on_click(cx.listener(move |view, e: &ClickEvent, window, cx| {
                                    if e.click_count() == 2 {
                                        view.start_rename(target, window, cx);
                                    } else {
                                        view.activate_tab(source, window, cx);
                                    }
                                })),
                        )
                        .child(
                            self.hint(format!("hint-close-{id}"), action)
                                .invisible()
                                .group_hover(group, |d| d.visible())
                                .flex_shrink_0()
                                .child(
                                    super::icon_button(format!("close-tab-{id}"))
                                        .accessibility_label(action)
                                        .icon(Icon::new(IconName::X).xsmall())
                                        .disabled(!self.available_at(Builtin::CloseTab, target, cx))
                                        .on_click(cx.listener(move |view, _, window, cx| {
                                            view.perform_at(Builtin::CloseTab, target, window, cx);
                                            cx.stop_propagation();
                                        })),
                                ),
                        ),
                )
                .children((prefs.interface.activity).then(|| {
                    div()
                        .id(format!("tab-info-{id}"))
                        .cursor_pointer()
                        .children(self.tab_activity(tab, cx))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.activate_tab(source, window, cx)
                        }))
                }))
                .children(selected.then(|| {
                    div()
                        .absolute()
                        .rounded_full()
                        .bg(theme.primary)
                        .left_0()
                        .top_1()
                        .bottom_1()
                        .w(px(2.))
                }))
                .context_menu(self.menu_for(MenuFor::Tab, target, cx))
                .occlude(true);
        row.into_any_element()
    }
    pub(super) fn activate_tab(
        &mut self,
        source: TabDrag,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let prefs = &settings::current(cx).agents;
        if prefs.show
            && prefs.focus
            && let Some(tab) = self
                .layout
                .as_ref()
                .and_then(|l| l.tree.workspace(source.workspace))
                .and_then(|w| w.tabs.iter().find(|t| t.id == source.tab))
            && tab.right.is_some()
        {
            let waiting = |s| {
                self.activity(s)
                    .and_then(|a| a.agent.as_ref())
                    .is_some_and(|a| a.state == AgentState::Waiting)
            };
            if let Some(surface) = tab
                .right
                .map(|right| if tab.focus == right { tab.left } else { right })
                && !waiting(tab.focus)
                && waiting(surface)
            {
                self.navigate(Request::Layout(LayoutAction::Focus { surface }), window, cx);
                return;
            }
        }
        if self.origin().source() == Some(source) {
            self.restore_focus(window, cx);
            return;
        }
        self.navigate(
            Request::Layout(LayoutAction::ActivateTab {
                workspace: source.workspace,
                tab: source.tab,
            }),
            window,
            cx,
        );
    }
}

fn split_label(
    pair: [(SurfaceId, String); 2],
    target: Origin,
    available: Pixels,
    size: Pixels,
    window: &Window,
    cx: &Context<WorkspaceView>,
) -> (Div, Pixels) {
    let theme = cx.theme();
    // Shape with the inherited interface font. Focus only changes the color,
    // so both hit areas keep their exact widths when switching panes.
    let widths = pair.each_ref().map(|(_, text)| {
        window
            .text_system()
            .shape_line(
                text.clone().into(),
                size,
                &[TextRun {
                    len: text.len(),
                    font: window.text_style().font(),
                    color: theme.sidebar_foreground,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                }],
                None,
            )
            .width
            .ceil()
    });
    let stacked = widths[0] + widths[1] + px(2. * GAP + 1.) > available;
    let line = size + px(4.);
    let mut label = div()
        .flex()
        .min_w_0()
        .flex_1()
        .text_size(size)
        .line_height(line)
        .when(stacked, |d| d.flex_col())
        .when(!stacked, |d| d.items_center().gap(px(GAP)));
    for (i, (surface, name)) in pair.into_iter().enumerate() {
        if i == 1 && !stacked {
            label = label.child(
                div()
                    .flex_shrink_0()
                    .w(px(1.))
                    .h(size)
                    .bg(theme.muted_foreground.opacity(0.55)),
            );
        }
        let focused = Some(surface) == target.surface;
        label = label.child(
            div()
                .id(format!("pane-title-{surface}"))
                .test_support()
                .role(Role::Button)
                .aria_label(name.clone())
                .min_w_0()
                .truncate()
                .h(line)
                .when(stacked, |d| d.w_full())
                .when(!stacked, |d| d.w(widths[i]).flex_shrink_0())
                .when(!focused, |d| d.text_color(theme.muted_foreground))
                .child(name)
                .on_click(cx.listener(move |view, event: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    if event.click_count() == 2 {
                        view.start_rename(target, window, cx);
                    } else {
                        view.navigate(Request::Layout(LayoutAction::Focus { surface }), window, cx);
                    }
                })),
        );
    }
    (label, if stacked { line * 2. + px(4.) } else { line })
}

pub(super) fn pane_label(tab: &Tab, surface: SurfaceId) -> &'static str {
    if tab.right.is_none() {
        ""
    } else if tab.split_axis == tuty_protocol::SplitAxis::Horizontal {
        if surface == tab.left {
            "Top · "
        } else {
            "Bottom · "
        }
    } else if surface == tab.left {
        "Left · "
    } else {
        "Right · "
    }
}

fn activity_detail(activity: &Activity) -> String {
    [
        activity.notification.clone(),
        activity.status.clone(),
        activity.progress.map(progress_label),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join("\n")
}

pub(super) fn progress_label(progress: Progress) -> String {
    let label = match progress {
        Progress::Paused { .. } => "Paused",
        Progress::Error { .. } => "Error",
        Progress::Indeterminate => "In progress",
        Progress::Normal { percent } => return format!("{percent}%"),
    };
    match progress.percent() {
        Some(p) => format!("{label} {p}%"),
        None => label.into(),
    }
}

fn progress_bar(progress: Progress, color: Hsla, border: Hsla) -> Div {
    let percent = progress.percent();
    div()
        .mt_0p5()
        .w_full()
        .h(px(2.))
        .rounded_full()
        .bg(border)
        .child(
            canvas(
                |_, _, _| {},
                move |mut bounds, _, window, _| {
                    if !window.content_mask().bounds.intersects(&bounds) {
                        return;
                    }
                    if progress == Progress::Indeterminate {
                        static START: std::sync::OnceLock<std::time::Instant> =
                            std::sync::OnceLock::new();
                        let t = START
                            .get_or_init(std::time::Instant::now)
                            .elapsed()
                            .as_secs_f32();
                        bounds.origin.x += bounds.size.width * (0.35 * (1. - (t * 3.).cos()));
                        bounds.size.width *= 0.3;
                        if window.is_visible() {
                            window.request_animation_frame();
                        }
                    } else {
                        bounds.size.width *= f32::from(percent.unwrap_or(100)) / 100.;
                    }
                    window.paint_quad(fill(bounds, color));
                },
            )
            .size_full(),
        )
}

#[cfg(test)]
mod tests {
    use super::{SurfaceId, Tab, TabTitle};
    use tuty_protocol::{SplitAxis, TabId};

    #[test]
    fn tab_title_uses_layout_order_and_only_distinct_automatic_names() {
        let left = SurfaceId::new();
        let right = SurfaceId::new();
        let mut tab = Tab {
            id: TabId::new(),
            name: "Custom".into(),
            automatic_title: true,
            context: None,
            left,
            right: Some(right),
            split_axis: SplitAxis::Vertical,
            split_hidden: false,
            focus: right,
            ratio: 500,
        };
        let name = |id| {
            if id == left {
                "Build".into()
            } else {
                "Tests".into()
            }
        };
        for axis in [SplitAxis::Vertical, SplitAxis::Horizontal] {
            tab.split_axis = axis;
            for hidden in [false, true] {
                tab.split_hidden = hidden;
                for focus in [left, right] {
                    tab.focus = focus;
                    assert_eq!(TabTitle::resolve(&tab, name).compact(), "Build │ Tests");
                }
            }
        }
        assert_eq!(TabTitle::resolve(&tab, |_| "Same".into()).compact(), "Same");
        tab.automatic_title = false;
        assert_eq!(
            TabTitle::resolve(&tab, |_| unreachable!()).compact(),
            "Custom"
        );
        tab.automatic_title = true;
        tab.right = None;
        tab.focus = left;
        assert_eq!(TabTitle::resolve(&tab, name).compact(), "Build");
    }
}
