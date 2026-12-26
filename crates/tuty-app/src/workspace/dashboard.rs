//! Read-only overview of workspace surfaces. A preview never controls its terminal session.
pub(super) mod preview;
use super::WorkspaceView;
use gpui_kit::{
    assets::IconName,
    base::Selectable,
    component::{
        ActiveTheme, Icon, Sizable,
        button::{Button, ButtonVariants},
        input::{Input, InputState},
        menu::{DropdownMenu, PopupMenuItem},
    },
    prelude::FluentBuilder,
    *,
};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};
use tuty_protocol::{
    Activity, AgentState, AgentStatus, Layout, LayoutAction, Request, Response, SessionId,
    SplitAxis, Status, SurfaceId, WorkspaceId,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Filter {
    All,
    Running,
    Exited,
    Attention,
    Agent(AgentState),
}

pub(super) struct Dashboard {
    search: Entity<InputState>,
    scope: Option<WorkspaceId>,
    agents: bool,
    filter: Filter,
    query: String,
    collapsed: HashSet<WorkspaceId>,
    show_projects: bool,
    grid_scroll: ScrollHandle,
    reveal: Cell<bool>,
    selected: Option<SurfaceId>,
    previews: HashMap<SessionId, Arc<preview::Sample>>,
    status: HashMap<SessionId, Status>,
    painted: Rc<RefCell<Vec<SessionId>>>,
    priority: Cell<Option<SessionId>>,
    _subscription: Subscription,
    _read: Task<()>,
}

impl Dashboard {
    fn reset_selection(&mut self) {
        self.selected = None;
        self.reveal.set(true);
        self.grid_scroll.set_offset(point(px(0.), px(0.)));
    }

    pub(super) fn reconcile(&mut self, layout: &Layout) {
        self.collapsed
            .retain(|id| layout.tree.workspace(*id).is_some());
        if self
            .scope
            .is_some_and(|id| layout.tree.workspace(id).is_none())
        {
            self.scope = None;
            self.reset_selection();
        }
    }

    fn collapsed(&self, id: WorkspaceId) -> bool {
        !self.agents && self.collapsed.contains(&id)
    }
}

// Neither OSC nor the CLI supplies a start time. Track only what this window
// observed and restart on a different waiting report or a lost connection.
#[derive(Default)]
pub(super) struct Waits(HashMap<SessionId, (AgentStatus, Instant)>);

impl Waits {
    pub(super) fn observe(&mut self, layout: &Layout) {
        self.0.retain(|id, (agent, _)| {
            layout.activity.get(id).and_then(|a| a.agent.as_ref()) == Some(agent)
        });
        for (&id, activity) in &layout.activity {
            if let Some(agent) = &activity.agent
                && agent.state == AgentState::Waiting
            {
                self.0
                    .entry(id)
                    .or_insert_with(|| (agent.clone(), Instant::now()));
            }
        }
    }

    fn label(&self, id: SessionId) -> Option<String> {
        let seconds = self.0.get(&id)?.1.elapsed().as_secs();
        Some(match seconds {
            0..=59 => format!("Seen {seconds}s"),
            60..=3599 => format!("Seen {}m", seconds / 60),
            _ => format!("Seen {}h {}m", seconds / 3600, seconds / 60 % 60),
        })
    }
}

struct Tile {
    workspace: WorkspaceId,
    project: String,
    title: String,
    task: Option<String>,
    side: &'static str,
    surface: SurfaceId,
    session: Option<SessionId>,
    extension: Option<String>,
    activity: Option<String>,
    agent: Option<AgentStatus>,
    attention: bool,
}

fn state_label(state: AgentState) -> &'static str {
    match state {
        AgentState::Waiting => "Waiting",
        AgentState::Working => "Working",
        AgentState::GoalActive => "Goal active",
        AgentState::Failed => "Failed",
        AgentState::Completed => "Completed",
        AgentState::Idle => "Idle",
    }
}

fn needs_attention(activity: &Activity) -> bool {
    activity.notification.is_some()
        || activity
            .agent
            .as_ref()
            .is_some_and(|a| matches!(a.state, AgentState::Waiting | AgentState::Failed))
}

fn side(axis: SplitAxis, second: bool) -> &'static str {
    match (axis, second) {
        (SplitAxis::Horizontal, false) => "Top",
        (SplitAxis::Horizontal, true) => "Bottom",
        (SplitAxis::Vertical, false) => "Left",
        (SplitAxis::Vertical, true) => "Right",
    }
}

const PREVIEWS_PER_POLL: usize = 12;
const POLL_INTERVAL: Duration = Duration::from_millis(330);
const GAP: f32 = 12.;

struct Group<'a> {
    workspace: WorkspaceId,
    name: &'a str,
    count: usize,
    header: bool,
    tiles: Vec<&'a Tile>,
}

fn grid_rows<'a>(
    tiles: &'a [Tile],
    columns: usize,
    collapsed: &HashSet<WorkspaceId>,
) -> Vec<Vec<Group<'a>>> {
    let mut rows = Vec::new();
    let mut band = Vec::new();
    let mut occupied = 0;
    for project in tiles.chunk_by(|a, b| a.workspace == b.workspace) {
        let first = &project[0];
        let count = project.len();
        let hidden = collapsed.contains(&first.workspace);
        let visible = if hidden { &[][..] } else { project };
        let group = |tiles: &[&'a Tile], header| Group {
            workspace: first.workspace,
            name: &first.project,
            count,
            header,
            tiles: tiles.to_vec(),
        };
        let width = visible.len().max(1);
        if occupied + width > columns && occupied != 0 {
            rows.push(std::mem::take(&mut band));
            occupied = 0;
        }
        let refs: Vec<_> = visible.iter().collect();
        if !hidden && width >= columns {
            rows.extend(
                refs.chunks(columns)
                    .enumerate()
                    .map(|(index, chunk)| vec![group(chunk, index == 0)]),
            );
        } else {
            band.push(group(&refs, true));
            occupied += width;
        }
    }
    if !band.is_empty() {
        rows.push(band);
    }
    rows
}

fn dashboard_surfaces(tiles: &[Tile], dashboard: &Dashboard) -> Vec<SurfaceId> {
    tiles
        .iter()
        .filter(|tile| !dashboard.collapsed(tile.workspace))
        .map(|tile| tile.surface)
        .collect()
}

fn selection(visible: &[SurfaceId], selected: Option<SurfaceId>) -> Option<SurfaceId> {
    selected
        .filter(|id| visible.contains(id))
        .or_else(|| visible.first().copied())
}

impl WorkspaceView {
    pub(super) fn toggle_dashboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dismiss_dashboard(cx) {
            self.restore_focus(window, cx);
            cx.notify();
            return;
        }
        self.hold_dashboard_geometry(true, cx);
        self.bar.popover = None;
        self.dismiss_menu(cx);
        self.finish_rename(false, cx);
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Find tasks or projects"));
        let subscription = cx.observe(&search, |view, search, cx| {
            if let Some(dashboard) = &mut view.dashboard {
                let query = search.read(cx).value().trim().to_lowercase();
                if dashboard.query != query {
                    dashboard.query = query;
                    dashboard.reset_selection();
                    cx.notify();
                }
            }
        });
        let path = self.socket.clone();
        let read = cx.spawn_in(window, async move |view, cx| {
            let client = cx
                .background_executor()
                .spawn(async move { tuty_client::Client::connect(&path) })
                .await;
            let Ok(mut client) = client else {
                return;
            };
            let mut cursor = 0;
            loop {
                let started = Instant::now();
                let targets = view.update_in(cx, |host, _, _| {
                    let dashboard = host.dashboard.as_ref()?;
                    if dashboard.agents {
                        return Some(None);
                    }
                    let painted = dashboard.painted.borrow();
                    let priority = dashboard.priority.get().filter(|id| painted.contains(id));
                    let rest = painted
                        .iter()
                        .copied()
                        .filter(|id| Some(*id) != priority)
                        .collect::<Vec<_>>();
                    let limit = PREVIEWS_PER_POLL - usize::from(priority.is_some());
                    let targets = priority
                        .into_iter()
                        .chain(
                            (0..rest.len().min(limit))
                                .map(|offset| rest[(cursor + offset) % rest.len()]),
                        )
                        .map(|id| {
                            (
                                id,
                                dashboard
                                    .previews
                                    .get(&id)
                                    .map(|preview| preview.frame.revision),
                            )
                        })
                        .collect::<Vec<_>>();
                    cursor = if rest.is_empty() {
                        0
                    } else {
                        (cursor + limit) % rest.len()
                    };
                    Some(Some(targets))
                });
                let Ok(Some(targets)) = targets else {
                    break;
                };
                let Some(targets) = targets else {
                    cx.background_executor().timer(POLL_INTERVAL).await;
                    if view
                        .update_in(cx, |host, _, cx| {
                            if !host.waits.0.is_empty() {
                                cx.notify();
                            }
                        })
                        .is_err()
                    {
                        break;
                    }
                    continue;
                };
                let (next_client, status, previews) = cx
                    .background_executor()
                    .spawn(async move {
                        let status = match client.request(Request::List) {
                            Ok(Response::Sessions(sessions)) => Some(
                                sessions
                                    .into_iter()
                                    .map(|session| (session.id, session.status))
                                    .collect::<HashMap<_, _>>(),
                            ),
                            _ => None,
                        };
                        let previews = targets
                            .into_iter()
                            .filter_map(|(id, revision)| {
                                match client.request(Request::Preview { id, revision }) {
                                    Ok(Response::Preview(frame)) => {
                                        Some((id, Arc::new(preview::Sample::new(frame))))
                                    }
                                    _ => None,
                                }
                            })
                            .collect::<Vec<_>>();
                        (client, status, previews)
                    })
                    .await;
                client = next_client;
                if view
                    .update_in(cx, |host, _, cx| {
                        if let Some(dashboard) = &mut host.dashboard {
                            let status_changed = status
                                .as_ref()
                                .is_some_and(|status| *status != dashboard.status);
                            let changed = status_changed || !previews.is_empty();
                            if let Some(status) = status {
                                dashboard.status = status;
                            }
                            if dashboard.agents {
                                return;
                            }
                            let painted = dashboard.painted.borrow();
                            dashboard.previews.retain(|id, _| painted.contains(id));
                            dashboard.previews.extend(
                                previews.into_iter().filter(|(id, _)| painted.contains(id)),
                            );
                            if changed {
                                cx.notify();
                            }
                        }
                    })
                    .is_err()
                {
                    break;
                }
                cx.background_executor()
                    // Keep the normal cadence inclusive of work, with breathing room on slow hosts.
                    .timer(
                        POLL_INTERVAL
                            .saturating_sub(started.elapsed())
                            .max(Duration::from_millis(30)),
                    )
                    .await;
            }
        });
        self.dashboard = Some(Dashboard {
            search: search.clone(),
            scope: self
                .active()
                .filter(|_| crate::settings::current(cx).dashboard.current_workspace)
                .map(|w| w.id),
            agents: false,
            filter: Filter::All,
            query: String::new(),
            collapsed: HashSet::new(),
            show_projects: false,
            grid_scroll: ScrollHandle::new(),
            reveal: Cell::new(true),
            selected: self.active().and_then(|workspace| workspace.focused()),
            previews: HashMap::new(),
            status: HashMap::new(),
            painted: Rc::new(RefCell::new(Vec::new())),
            priority: Cell::new(None),
            _subscription: subscription,
            _read: read,
        });
        cx.focus_view(&search, window);
        cx.notify();
    }

    pub(super) fn dismiss_dashboard(&mut self, cx: &mut Context<Self>) -> bool {
        if self.dashboard.take().is_none() {
            return false;
        }
        self.hold_dashboard_geometry(false, cx);
        true
    }

    fn hold_dashboard_geometry(&self, held: bool, cx: &mut Context<Self>) {
        for pane in self
            .panes
            .values()
            .chain(self.scratch.surface().and_then(|id| self.scratch.pane(id)))
        {
            pane.view
                .update(cx, |terminal, cx| terminal.hold_geometry(held, cx));
        }
    }

    pub(super) fn dashboard_focus(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if let Some(dashboard) = &self.dashboard {
            cx.focus_view(&dashboard.search, window);
            return true;
        }
        false
    }

    fn dashboard_tiles(&self, dashboard: &Dashboard, cx: &App) -> Vec<Tile> {
        let Some(layout) = &self.layout else {
            return Vec::new();
        };
        let mut tiles = Vec::new();
        for workspace in &layout.tree.workspaces {
            if dashboard.scope.is_some_and(|id| id != workspace.id) {
                continue;
            }
            let project = self.effective_workspace_name(workspace);
            for tab in workspace.tabs() {
                for surface in tab.surfaces() {
                    let Some(info) = layout.surface(surface) else {
                        continue;
                    };
                    let status = info.session.and_then(|id| dashboard.status.get(&id));
                    let activity = info.session.and_then(|id| layout.activity.get(&id));
                    let agent = activity
                        .and_then(|a| a.agent.as_ref())
                        .filter(|a| a.source.is_some());
                    if dashboard.agents && agent.is_none() {
                        continue;
                    }
                    let attention = activity.is_some_and(needs_attention);
                    let included = match dashboard.filter {
                        Filter::All => true,
                        Filter::Running => status == Some(&Status::Running),
                        Filter::Exited => {
                            matches!(status, Some(Status::Exited { .. } | Status::Failed { .. }))
                        }
                        Filter::Attention => attention,
                        Filter::Agent(state) => agent.is_some_and(|a| a.state == state),
                    };
                    if !included {
                        continue;
                    }
                    let side = if tab.right.is_some() {
                        side(tab.split_axis, surface != tab.left)
                    } else {
                        ""
                    };
                    // Search terminal metadata independently from the shared tab
                    // context, including when a split is collapsed or renamed.
                    let has_terminal_title = info
                        .session
                        .and_then(|id| self.titles.get(&id))
                        .map(String::as_str)
                        .or_else(|| self.panes.get(&surface)?.view.read(cx).title())
                        .is_some_and(|title| !title.is_empty() && title != "Terminal");
                    let pane_title = self.surface_title(tab, surface, cx);
                    let terminal = has_terminal_title.then_some(pane_title.as_str());
                    let title = if tab.automatic_title
                        && (info.extension.is_some() || has_terminal_title)
                    {
                        &pane_title
                    } else {
                        &tab.name
                    };
                    let task = tab.context.as_deref().or(terminal);
                    let mut details = Vec::new();
                    if let Some(a) = activity {
                        details.extend(a.notification.clone());
                        details.extend(a.status.clone());
                        details.extend(a.progress.map(super::sidebar::progress_label));
                    }
                    if !dashboard.query.is_empty()
                        && ![
                            Some(project),
                            Some(title.as_str()),
                            Some(side),
                            tab.context.as_deref(),
                            terminal,
                            agent.and_then(|a| a.name.as_deref()),
                            agent.and_then(|a| a.reason.as_deref()),
                            agent.map(|a| state_label(a.state)),
                        ]
                        .into_iter()
                        .flatten()
                        .chain(details.iter().map(String::as_str))
                        .any(|s| s.to_lowercase().contains(&dashboard.query))
                    {
                        continue;
                    }
                    tiles.push(Tile {
                        workspace: workspace.id,
                        project: project.to_owned(),
                        title: title.clone(),
                        task: task.map(str::to_owned),
                        side,
                        surface,
                        session: info.session,
                        extension: info.extension.as_ref().map(|kind| kind.title.clone()),
                        activity: (!details.is_empty()).then(|| details.join(" · ")),
                        agent: agent.cloned(),
                        attention,
                    });
                }
            }
        }
        if dashboard.agents {
            tiles.sort_by_key(|t| match t.agent.as_ref().map(|a| a.state) {
                Some(AgentState::Waiting) => 0,
                Some(AgentState::Failed) => 1,
                Some(AgentState::Working) => 2,
                Some(AgentState::GoalActive) => 3,
                _ => 4,
            });
        }
        tiles
    }

    fn open_from_dashboard(
        &mut self,
        surface: SurfaceId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.layout.as_ref().is_some_and(|layout| {
            layout.tree.workspaces.iter().any(|workspace| {
                workspace
                    .tabs()
                    .any(|tab| tab.surfaces().any(|id| id == surface))
            })
        }) {
            self.navigate(Request::Layout(LayoutAction::Focus { surface }), window, cx);
        }
    }

    fn highlight_dashboard(&mut self, surface: SurfaceId, reveal: bool, cx: &mut Context<Self>) {
        if let Some(dashboard) = &mut self.dashboard
            && dashboard.selected != Some(surface)
        {
            dashboard.selected = Some(surface);
            dashboard.reveal.set(reveal);
            cx.notify();
        }
    }

    pub(super) fn dashboard_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(dashboard) = &self.dashboard else {
            return false;
        };
        // Leave navigation keys to the open workspace menu.
        if self.palette.is_some()
            || crate::settings::is_open(window, cx)
            || !dashboard
                .search
                .focus_handle(cx)
                .contains_focused(window, cx)
        {
            return false;
        }
        let key = event.keystroke.key.as_str();
        match key {
            "escape" => self.toggle_dashboard(window, cx),
            "up" | "down" | "enter" | "pageup" | "pagedown"
                if !event.keystroke.modifiers.modified() =>
            {
                let visible = dashboard_surfaces(&self.dashboard_tiles(dashboard, cx), dashboard);
                let Some(surface) = selection(&visible, dashboard.selected) else {
                    return true;
                };
                let index = visible
                    .iter()
                    .position(|&id| id == surface)
                    .unwrap_or_default();
                if key == "enter" {
                    self.open_from_dashboard(surface, window, cx);
                } else {
                    let next = match key {
                        "up" => (index + visible.len() - 1) % visible.len(),
                        "down" => (index + 1) % visible.len(),
                        "pageup" => index.saturating_sub(PREVIEWS_PER_POLL),
                        _ => (index + PREVIEWS_PER_POLL).min(visible.len() - 1),
                    };
                    self.highlight_dashboard(visible[next], true, cx);
                }
            }
            _ => return false,
        }
        true
    }

    pub(super) fn dashboard_element(
        &self,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let dashboard = self.dashboard.as_ref()?;
        let tiles = self.dashboard_tiles(dashboard, cx);
        let theme = cx.theme();
        let viewport = f32::from(window.viewport_size().width);
        let show_projects = dashboard.show_projects && !dashboard.agents;
        let projects_width = if show_projects && viewport >= 720. {
            200.
        } else {
            0.
        };
        let available = (viewport - projects_width - 36.).max(1.);
        let (min, max) = if dashboard.scope.is_some() {
            (560., 900.)
        } else {
            (360., 540.)
        };
        let columns =
            (((available + GAP) / (min + GAP)).floor().max(1.) as usize).min(tiles.len().max(1));
        let width = px(((available - GAP * (columns - 1) as f32) / columns as f32).min(max));
        let height = (width * 0.56).max(px(155.));
        let rows = if dashboard.agents {
            Vec::new()
        } else {
            grid_rows(&tiles, columns, &dashboard.collapsed)
        };
        let visible = dashboard_surfaces(&tiles, dashboard);
        let selected = selection(&visible, dashboard.selected);
        if dashboard.reveal.replace(false) {
            let index = if dashboard.agents {
                visible.iter().position(|&id| Some(id) == selected)
            } else {
                rows.iter().position(|row| {
                    row.iter()
                        .any(|g| g.tiles.iter().any(|t| Some(t.surface) == selected))
                })
            };
            if let Some(index) = index {
                dashboard.grid_scroll.scroll_to_item(index);
            }
        }
        dashboard.priority.set(
            tiles
                .iter()
                .find(|t| Some(t.surface) == selected)
                .and_then(|t| t.session),
        );
        let mut choices = vec![(None, "All Workspaces".to_owned())];
        if let Some(layout) = &self.layout {
            for workspace in &layout.tree.workspaces {
                let name = self.effective_workspace_name(workspace);
                let duplicate =
                    name == "All Workspaces"
                        || layout.tree.workspaces.iter().any(|w| {
                            w.id != workspace.id && self.effective_workspace_name(w) == name
                        });
                let label = if duplicate {
                    format!("{name} · {}", &workspace.id.to_string()[..8])
                } else {
                    name.to_owned()
                };
                choices.push((Some(workspace.id), label));
            }
        }
        let scope = dashboard.scope;
        let scope_label = choices
            .iter()
            .find(|(id, _)| *id == scope)
            .unwrap_or(&choices[0])
            .1
            .clone();
        let owner = cx.weak_entity();
        let filters = if dashboard.agents {
            vec![
                (Filter::All, "All"),
                (Filter::Agent(AgentState::Waiting), "Waiting"),
                (Filter::Agent(AgentState::Working), "Working"),
                (Filter::Agent(AgentState::GoalActive), "Goal active"),
                (Filter::Agent(AgentState::Failed), "Failed"),
                (Filter::Agent(AgentState::Completed), "Completed"),
                (Filter::Agent(AgentState::Idle), "Idle"),
                (Filter::Attention, "Needs Attention"),
            ]
        } else {
            vec![
                (Filter::All, "All"),
                (Filter::Running, "Running"),
                (Filter::Exited, "Exited"),
                (Filter::Attention, "Needs Attention"),
            ]
        };
        let painted = dashboard.painted.clone();
        let toolbar = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .px_4()
            .py_2()
            .border_b_1()
            .border_color(theme.border)
            .children((!dashboard.agents).then(|| {
                Button::new("dashboard-projects")
                    .ghost()
                    .small()
                    .icon(IconName::PanelLeft)
                    .accessibility_label("Show project list")
                    .selected(dashboard.show_projects)
                    .on_click(cx.listener(|view, _, window, cx| {
                        if let Some(dashboard) = &mut view.dashboard {
                            dashboard.show_projects = !dashboard.show_projects;
                            dashboard.reveal.set(true);
                        }
                        view.restore_focus(window, cx);
                        cx.notify();
                    }))
            }))
            .child(
                div()
                    .w(px(if viewport < 840. { 152. } else { 208. }))
                    .max_w_full()
                    .child(Input::new(&dashboard.search).id("dashboard-search")),
            )
            .child(
                Button::new("dashboard-scope")
                    .small()
                    .outline()
                    .icon(IconName::ChevronDown)
                    .max_w(px(220.))
                    .overflow_hidden()
                    .label(scope_label)
                    .dropdown_menu(move |mut menu, _, _| {
                        for (id, label) in choices.iter().cloned() {
                            let owner = owner.clone();
                            menu =
                                menu.item(PopupMenuItem::new(label).checked(id == scope).on_click(
                                    move |_, w, cx| {
                                        let _ = owner.update(cx, |view, cx| {
                                            if let Some(dashboard) = &mut view.dashboard {
                                                dashboard.scope = id.filter(|id| {
                                                    view.layout.as_ref().is_some_and(|l| {
                                                        l.tree.workspace(*id).is_some()
                                                    })
                                                });
                                                dashboard.collapsed.retain(|ws| Some(*ws) != id);
                                                dashboard.reset_selection();
                                            }
                                            view.restore_focus(w, cx);
                                            cx.notify();
                                        });
                                    },
                                ));
                        }
                        menu.scrollable(true)
                    }),
            )
            .child(
                Button::new("dashboard-agents")
                    .small()
                    .outline()
                    .label("Agents")
                    .selected(dashboard.agents)
                    .on_click(cx.listener(|view, _, window, cx| {
                        if let Some(dashboard) = &mut view.dashboard {
                            dashboard.agents = !dashboard.agents;
                            dashboard.filter = Filter::All;
                            dashboard.reset_selection();
                            dashboard.painted.borrow_mut().clear();
                            dashboard.previews.clear();
                        }
                        view.restore_focus(window, cx);
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .children(filters.into_iter().map(|(filter, label)| {
                        Button::new(format!("dashboard-filter-{label}"))
                            .small()
                            .ghost()
                            .label(label)
                            .selected(filter == dashboard.filter)
                            .on_click(cx.listener(move |view, _, window, cx| {
                                if let Some(dashboard) = &mut view.dashboard {
                                    dashboard.filter = filter;
                                    dashboard.reset_selection();
                                }
                                view.restore_focus(window, cx);
                                cx.notify();
                            }))
                    })),
            )
            .child(div().flex_1())
            .child(
                Button::new("dismiss-dashboard")
                    .small()
                    .ghost()
                    .icon(IconName::X)
                    .accessibility_label("Close Dashboard")
                    .on_click(cx.listener(|view, _, window, cx| view.toggle_dashboard(window, cx))),
            );

        let project_list = show_projects.then(|| {
            div()
                .id("dashboard-project-list")
                .test_support()
                .role(Role::Group)
                .aria_label("Projects")
                .w(if projects_width > 0. {
                    px(projects_width)
                } else {
                    px(160.)
                })
                .flex_shrink_0()
                .min_h_0()
                .overflow_y_scroll()
                .p_2()
                .bg(theme.sidebar)
                .border_r_1()
                .border_color(theme.border)
                .when(projects_width == 0., |list| {
                    list.absolute().top_0().bottom_0().left_0().occlude()
                })
                .children(
                    tiles
                        .chunk_by(|a, b| a.workspace == b.workspace)
                        .map(|project| {
                            div()
                                .pb_2()
                                .child(
                                    div()
                                        .px_2()
                                        .py_1()
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .truncate()
                                        .child(project[0].project.clone()),
                                )
                                .children(project.iter().map(|tile| {
                                    let target = tile.surface;
                                    let active = Some(target) == selected;
                                    Button::new(format!("dashboard-list-pane-{target}"))
                                        .small()
                                        .ghost()
                                        .w_full()
                                        .justify_start()
                                        .label(format!("{} {}", tile.side, tile.title))
                                        .selected(active)
                                        .on_click(cx.listener(move |view, _, window, cx| {
                                            view.open_from_dashboard(target, window, cx);
                                        }))
                                }))
                        }),
                )
        });
        let content = div()
            .flex_1()
            .min_h_0()
            .flex()
            .relative()
            .flex_row_reverse()
            .child(
                div()
                    .on_children_prepainted(move |_, _, _| painted.borrow_mut().clear())
                    .id("dashboard-grid")
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&dashboard.grid_scroll)
                    .px_4()
                    .py_3()
                    .children(tiles.is_empty().then(|| {
                        div()
                            .py_6()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(if dashboard.agents {
                                "No matching agents"
                            } else {
                                "No matching panes"
                            })
                    }))
                    .children(
                        tiles
                            .iter()
                            .filter(|_| dashboard.agents)
                            .map(|tile| self.agent_row(tile, selected, cx)),
                    )
                    .children(rows.into_iter().map(|row| {
                        div()
                            .flex()
                            .gap(px(GAP))
                            .pb_4()
                            .children(row.into_iter().map(|group| {
                                let workspace = group.workspace;
                                let collapsed = dashboard.collapsed.contains(&workspace);
                                let metadata = self
                                    .project_config(workspace)
                                    .map(|config| &config.workspace);
                                let icon = metadata
                                    .and_then(|m| m.icon)
                                    .map_or(IconName::Folder, |icon| icon.icon());
                                let color = metadata
                                    .and_then(|m| m.color())
                                    .unwrap_or(theme.muted_foreground);
                                div()
                                    .min_w_0()
                                    .w(width * group.tiles.len().max(1) as f32
                                        + px(GAP * group.tiles.len().saturating_sub(1) as f32))
                                    .children(group.header.then(|| {
                                        div()
                                            .id(format!("dashboard-project-{workspace}"))
                                            .test_support()
                                            .role(Role::Button)
                                            .aria_label(group.name.to_owned())
                                            .cursor_pointer()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .pb_2()
                                            .child(
                                                Icon::new(if collapsed {
                                                    IconName::ChevronRight
                                                } else {
                                                    IconName::ChevronDown
                                                })
                                                .xsmall(),
                                            )
                                            .child(Icon::new(icon).small().text_color(color))
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .text_sm()
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .truncate()
                                                    .child(group.name.to_owned()),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(theme.muted_foreground)
                                                    .child(group.count.to_string()),
                                            )
                                            .on_click(cx.listener(move |view, _, window, cx| {
                                                if let Some(dashboard) = &mut view.dashboard
                                                    && !dashboard.collapsed.remove(&workspace)
                                                {
                                                    dashboard.collapsed.insert(workspace);
                                                }
                                                view.restore_focus(window, cx);
                                                cx.notify();
                                            }))
                                    }))
                                    .children((!group.header).then(|| {
                                        div()
                                            .pb_2()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .truncate()
                                            .child(group.name.to_owned())
                                    }))
                                    .child(div().flex().gap(px(GAP)).children(
                                        group.tiles.into_iter().map(|tile| {
                                            self.dashboard_tile(
                                                tile, dashboard, selected, width, height, cx,
                                            )
                                        }),
                                    ))
                            }))
                    })),
            )
            .children(project_list);
        Some(
            deferred(
                div()
                    .id("workspace-dashboard")
                    .test_support()
                    .role(Role::Group)
                    .aria_label("Dashboard")
                    .absolute()
                    .inset_0()
                    .occlude()
                    .bg(theme.background)
                    .flex()
                    .flex_col()
                    .child(toolbar)
                    .child(content),
            )
            .with_priority(2)
            .into_any_element(),
        )
    }

    fn dashboard_tile(
        &self,
        tile: &Tile,
        dashboard: &Dashboard,
        selected: Option<SurfaceId>,
        width: Pixels,
        height: Pixels,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let surface = tile.surface;
        let active = Some(surface) == selected;
        let colors = crate::settings::colors(cx).clone();
        let bg = colors.background_hsla();
        let draw = preview::Renderer {
            colors,
            family: theme.mono_font_family.clone(),
            base_size: theme.mono_font_size,
            symbol_fallback: crate::settings::symbol_fallback(cx),
        };
        let status = tile.session.and_then(|id| dashboard.status.get(&id));
        let state = match status {
            Some(Status::Exited { .. }) => Some("Exited"),
            Some(Status::Failed { .. }) => Some("Failed"),
            _ => tile.agent.as_ref().map(|a| state_label(a.state)),
        };
        let label = state
            .into_iter()
            .chain(tile.activity.as_deref())
            .collect::<Vec<_>>()
            .join(" · ");
        let frame = tile
            .session
            .and_then(|id| dashboard.previews.get(&id))
            .cloned();
        let painted = dashboard.painted.clone();
        let description = frame.as_ref().map(|sample| sample.description.clone());
        let waiting = frame.is_none() && tile.extension.is_none();
        let accent = if tile.attention {
            crate::settings::notification_text(theme)
        } else {
            theme.muted_foreground
        };
        self.dashboard_target(
            tile,
            selected,
            format!("{} · {} {} {}", tile.project, tile.title, tile.side, label),
            cx,
        )
        .w(width)
        .h(height)
        .flex_shrink_0()
        .flex()
        .flex_col()
        .rounded(px(7.))
        .overflow_hidden()
        .border_1()
        .border_color(if active {
            theme.foreground
        } else {
            theme.border
        })
        .bg(bg)
        .child(
            div()
                .h(px(28.))
                .flex_shrink_0()
                .px_2()
                .flex()
                .items_center()
                .gap_2()
                .bg(theme.sidebar)
                .text_xs()
                .when(!tile.side.is_empty(), |header| {
                    header.child(
                        div()
                            .flex_shrink_0()
                            .text_color(theme.muted_foreground)
                            .child(tile.side),
                    )
                })
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(tile.title.clone()),
                )
                .child(div().flex_1())
                .when(tile.attention, |header| {
                    header.child(Icon::new(IconName::BellDot).xsmall().text_color(accent))
                })
                .when(!label.is_empty(), |header| {
                    header.child(div().min_w_0().truncate().text_color(accent).child(label))
                }),
        )
        .child(
            div()
                .flex_1()
                .min_h_0()
                .relative()
                .children(tile.session.map(|session| {
                    let thumbnail = div().absolute().inset_0().child(
                        canvas(
                            |_, _, _| {},
                            move |bounds, _, window, _| {
                                if window.content_mask().bounds.intersects(&bounds) {
                                    painted.borrow_mut().push(session);
                                    if let Some(frame) = &frame {
                                        draw.paint(frame, bounds, window);
                                    }
                                }
                            },
                        )
                        .size_full(),
                    );
                    if let Some(description) = description {
                        thumbnail
                            .id(format!("dashboard-thumbnail-{surface}"))
                            .test_support()
                            .role(Role::Group)
                            .aria_label(description)
                            .into_any_element()
                    } else {
                        thumbnail.into_any_element()
                    }
                }))
                .children(tile.extension.as_ref().map(|title| {
                    div()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap_2()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .children(
                            self.extension_icon(surface)
                                .map(|icon| Icon::new(icon).small()),
                        )
                        .child(title.clone())
                }))
                .children(waiting.then(|| {
                    div()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(if tile.session.is_some() && self.connected {
                            "Waiting for preview…"
                        } else {
                            "Preview unavailable"
                        })
                })),
        )
        .into_any_element()
    }

    fn dashboard_target(
        &self,
        tile: &Tile,
        selected: Option<SurfaceId>,
        label: String,
        cx: &Context<Self>,
    ) -> impl Styled + ParentElement + IntoElement + use<> {
        let surface = tile.surface;
        div()
            .id(format!("dashboard-pane-{surface}"))
            .test_support()
            .role(Role::Button)
            .aria_label(label)
            .aria_selected(Some(surface) == selected)
            .cursor_pointer()
            .on_hover(cx.listener(move |view, hovered, _, cx| {
                if *hovered {
                    view.highlight_dashboard(surface, false, cx);
                }
            }))
            .on_click(
                cx.listener(move |view, _, window, cx| {
                    view.open_from_dashboard(surface, window, cx)
                }),
            )
    }

    fn agent_row(
        &self,
        tile: &Tile,
        selected: Option<SurfaceId>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let agent = tile
            .agent
            .as_ref()
            .expect("Agents mode only lists reported agents");
        let state = state_label(agent.state);
        let color = crate::settings::current(cx)
            .agents
            .indicator(agent.state, theme)
            .map_or(theme.muted_foreground, |(_, color)| color);
        let time = tile
            .session
            .and_then(|id| self.waits.label(id))
            .unwrap_or_default();
        let task = tile.task.as_deref().unwrap_or(&tile.title);
        let info = [
            Some(tile.project.as_str()),
            (task != tile.title).then_some(tile.title.as_str()),
            (!tile.side.is_empty()).then_some(tile.side),
            agent.name.as_deref(),
            agent.reason.as_deref(),
            tile.activity.as_deref(),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
        self.dashboard_target(
            tile,
            selected,
            format!("{state} · {task} · {info} · {time}"),
            cx,
        )
        .flex()
        .items_center()
        .gap_2()
        .px_3()
        .py_1()
        .mb_1()
        .rounded_md()
        .bg(theme.sidebar)
        .border_1()
        .border_color(if Some(tile.surface) == selected {
            theme.foreground
        } else {
            theme.border
        })
        .child(
            div()
                .w(px(90.))
                .flex_shrink_0()
                .text_sm()
                .text_color(color)
                .child(state),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .truncate()
                        .child(task.to_owned()),
                )
                .child(
                    div()
                        .text_xs()
                        .truncate()
                        .text_color(theme.muted_foreground)
                        .child(info),
                ),
        )
        .child(
            div()
                .flex_shrink_0()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(time),
        )
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{Activity, AgentState, AgentStatus, SplitAxis, needs_attention, side};

    #[test]
    fn attention_tracks_each_agent_even_without_notifications() {
        for (state, expected) in [
            (AgentState::Idle, false),
            (AgentState::Working, false),
            (AgentState::GoalActive, false),
            (AgentState::Completed, false),
            (AgentState::Failed, true),
            (AgentState::Waiting, true),
        ] {
            let mut activity = Activity {
                agent: Some(AgentStatus {
                    state,
                    ..AgentStatus::default()
                }),
                ..Activity::default()
            };
            assert_eq!(needs_attention(&activity), expected);
            activity.notification = Some("Review".into());
            assert!(needs_attention(&activity));
        }
    }

    #[test]
    fn split_labels_follow_layout_order() {
        assert_eq!(side(SplitAxis::Horizontal, false), "Top");
        assert_eq!(side(SplitAxis::Horizontal, true), "Bottom");
        assert_eq!(side(SplitAxis::Vertical, false), "Left");
        assert_eq!(side(SplitAxis::Vertical, true), "Right");
    }
}
