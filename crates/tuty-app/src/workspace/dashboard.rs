//! Read-only overview of tabs. A preview never controls its terminal session.
mod preview;
use super::WorkspaceView;
use gpui_kit::{
    assets::IconName,
    base::Selectable,
    component::{
        ActiveTheme, Icon, Sizable,
        button::{Button, ButtonVariants},
        input::{Input, InputState},
    },
    prelude::FluentBuilder,
    *,
};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    rc::Rc,
    sync::Arc,
    time::Duration,
};
use tuty_protocol::{
    LayoutAction, Preview, Request, Response, SessionId, SplitAxis, Status, SurfaceId, TabId,
    WorkspaceId,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Filter {
    All,
    Running,
    Exited,
    Attention,
}

pub(super) struct Dashboard {
    search: Entity<InputState>,
    current_workspace: bool,
    filter: Filter,
    query: String,
    collapsed: HashSet<WorkspaceId>,
    show_projects: bool,
    grid_scroll: ScrollHandle,
    reveal: Cell<bool>,
    selected: Option<SurfaceId>,
    previews: HashMap<SessionId, Arc<Preview>>,
    status: HashMap<SessionId, Status>,
    painted: Rc<RefCell<Vec<SessionId>>>,
    priority: Cell<Option<SessionId>>,
    _subscription: Subscription,
    _read: Task<()>,
}

#[derive(Clone)]
struct Tile {
    workspace: WorkspaceId,
    project: String,
    tab: TabId,
    title: String,
    ratio: u16,
    axis: SplitAxis,
    focus: SurfaceId,
    panes: Vec<PreviewPane>,
}

#[derive(Clone)]
struct PreviewPane {
    surface: SurfaceId,
    session: Option<SessionId>,
    extension: Option<String>,
    activity: Option<String>,
    attention: bool,
}

const PREVIEWS_PER_POLL: usize = 12;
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
        .filter(|tile| !dashboard.collapsed.contains(&tile.workspace))
        .flat_map(|tile| tile.panes.iter().map(|pane| pane.surface))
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
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Find tabs or projects"));
        let subscription = cx.observe(&search, |view, search, cx| {
            if let Some(dashboard) = &mut view.dashboard {
                let query = search.read(cx).value().trim().to_lowercase();
                if dashboard.query != query {
                    dashboard.query = query;
                    dashboard.selected = None;
                    dashboard.reveal.set(true);
                    dashboard.grid_scroll.set_offset(point(px(0.), px(0.)));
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
                let targets = view.update_in(cx, |host, _, _| {
                    let dashboard = host.dashboard.as_ref()?;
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
                                dashboard.previews.get(&id).map(|preview| preview.revision),
                            )
                        })
                        .collect::<Vec<_>>();
                    cursor = if rest.is_empty() {
                        0
                    } else {
                        (cursor + limit) % rest.len()
                    };
                    Some(targets)
                });
                let Ok(Some(targets)) = targets else {
                    break;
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
                                    Ok(Response::Preview(frame)) => Some((id, Arc::new(frame))),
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
                    .timer(Duration::from_millis(330))
                    .await;
            }
        });
        self.dashboard = Some(Dashboard {
            search: search.clone(),
            current_workspace: crate::settings::current(cx).dashboard.current_workspace,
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
        let query = dashboard.query.as_str();
        layout
            .tree
            .workspaces
            .iter()
            .filter(|workspace| {
                !dashboard.current_workspace || Some(workspace.id) == layout.tree.active
            })
            .flat_map(|workspace| workspace.tabs().map(move |tab| (workspace, tab)))
            .filter_map(|(workspace, tab)| {
                let title = self.tab_title(tab, cx);
                if !title.to_lowercase().contains(query)
                    && !self
                        .effective_workspace_name(workspace)
                        .to_lowercase()
                        .contains(query)
                {
                    return None;
                }
                let panes = tab
                    .surfaces()
                    .filter_map(|surface| {
                        let info = layout.surface(surface)?;
                        let activity = info.session.and_then(|id| layout.activity.get(&id));
                        let attention = activity.is_some_and(|entry| entry.notification.is_some());
                        let label = activity.and_then(|entry| {
                            entry.notification.clone().or_else(|| {
                                match (
                                    &entry.status,
                                    entry.progress.map(super::sidebar::progress_label),
                                ) {
                                    (Some(status), Some(progress)) => {
                                        Some(format!("{status} · {progress}"))
                                    }
                                    (None, Some(progress)) => Some(progress),
                                    (status, None) => status.clone(),
                                }
                            })
                        });
                        Some(PreviewPane {
                            surface,
                            session: info.session,
                            extension: info.extension.as_ref().map(|kind| kind.title.clone()),
                            activity: label,
                            attention,
                        })
                    })
                    .collect::<Vec<_>>();
                let included = dashboard.filter == Filter::All
                    || panes.iter().any(|pane| {
                        let status = pane.session.and_then(|id| dashboard.status.get(&id));
                        match dashboard.filter {
                            Filter::All => true,
                            Filter::Running => status == Some(&Status::Running),
                            Filter::Exited => matches!(
                                status,
                                Some(Status::Exited { .. } | Status::Failed { .. })
                            ),
                            Filter::Attention => pane.attention,
                        }
                    });
                included.then_some(Tile {
                    workspace: workspace.id,
                    project: self.effective_workspace_name(workspace).to_owned(),
                    tab: tab.id,
                    title,
                    ratio: tab.ratio,
                    axis: tab.split_axis,
                    focus: tab.focus,
                    panes,
                })
            })
            .collect()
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
        if self.palette.is_some() || crate::settings::is_open(window, cx) {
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
        let projects_width = if dashboard.show_projects && viewport >= 720. {
            200.
        } else {
            0.
        };
        let available = (viewport - projects_width - 36.).max(1.);
        let columns =
            (((available + GAP) / (360. + GAP)).floor().max(1.) as usize).min(tiles.len().max(1));
        let width = px(((available - GAP * (columns - 1) as f32) / columns as f32).min(540.));
        let height = (width * 0.56).clamp(px(155.), px(300.));
        let rows = grid_rows(&tiles, columns, &dashboard.collapsed);
        let visible = dashboard_surfaces(&tiles, dashboard);
        let selected = selection(&visible, dashboard.selected);
        if dashboard.reveal.replace(false)
            && let Some(index) = rows.iter().position(|row| {
                row.iter().any(|group| {
                    group
                        .tiles
                        .iter()
                        .any(|tile| tile.panes.iter().any(|pane| Some(pane.surface) == selected))
                })
            })
        {
            dashboard.grid_scroll.scroll_to_item(index);
        }
        dashboard.priority.set(
            tiles
                .iter()
                .flat_map(|tile| &tile.panes)
                .find(|pane| Some(pane.surface) == selected)
                .and_then(|pane| pane.session),
        );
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
            .child(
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
                    })),
            )
            .child(
                div()
                    .w(px(208.))
                    .max_w_full()
                    .child(Input::new(&dashboard.search).id("dashboard-search")),
            )
            .child(
                Button::new("dashboard-scope")
                    .small()
                    .outline()
                    .label(if dashboard.current_workspace {
                        "Current Workspace"
                    } else {
                        "All Workspaces"
                    })
                    .on_click(cx.listener(|view, _, window, cx| {
                        if let Some(dashboard) = &mut view.dashboard {
                            dashboard.current_workspace = !dashboard.current_workspace;
                            dashboard.selected = None;
                            dashboard.reveal.set(true);
                            dashboard.grid_scroll.set_offset(point(px(0.), px(0.)));
                        }
                        view.restore_focus(window, cx);
                        cx.notify();
                    })),
            )
            .child(
                div().flex().flex_wrap().gap_1().children(
                    [
                        (Filter::All, "All"),
                        (Filter::Running, "Running"),
                        (Filter::Exited, "Exited"),
                        (Filter::Attention, "Needs Attention"),
                    ]
                    .map(|(filter, label)| {
                        Button::new(format!("dashboard-filter-{label}"))
                            .small()
                            .ghost()
                            .label(label)
                            .selected(filter == dashboard.filter)
                            .on_click(cx.listener(move |view, _, window, cx| {
                                if let Some(dashboard) = &mut view.dashboard {
                                    dashboard.filter = filter;
                                    dashboard.selected = None;
                                    dashboard.reveal.set(true);
                                    dashboard.grid_scroll.set_offset(point(px(0.), px(0.)));
                                }
                                view.restore_focus(window, cx);
                                cx.notify();
                            }))
                    }),
                ),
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

        let project_list = dashboard.show_projects.then(|| {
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
                                    let target = tile.focus;
                                    let active = tile
                                        .panes
                                        .iter()
                                        .any(|pane| Some(pane.surface) == selected);
                                    Button::new(format!("dashboard-list-tab-{}", tile.tab))
                                        .small()
                                        .ghost()
                                        .w_full()
                                        .justify_start()
                                        .label(tile.title.clone())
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
                            .child("No matching tabs")
                    }))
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
        let stacked = tile.axis == SplitAxis::Horizontal;
        let split = tile.panes.len() == 2;
        let tile_active = tile.panes.iter().any(|pane| Some(pane.surface) == selected);
        div()
            .id(format!("dashboard-tab-{}", tile.tab))
            .test_support()
            .role(Role::Group)
            .aria_label(tile.title.clone())
            .relative()
            .w(width)
            .h(height)
            .flex_shrink_0()
            .rounded(px(6.))
            .border_1()
            .border_color(theme.border)
            .bg(theme.border)
            .child(
                div()
                    .size_full()
                    .flex()
                    .gap(px(1.))
                    .rounded(px(5.))
                    .overflow_hidden()
                    .when(stacked, |body| body.flex_col())
                    .children(tile.panes.iter().enumerate().map(|(index, pane)| {
                        let surface = pane.surface;
                        let active = selected == Some(surface);
                        let status = pane.session.and_then(|id| dashboard.status.get(&id));
                        let state = match status {
                            Some(Status::Exited { .. }) => Some("Exited"),
                            Some(Status::Failed { .. }) => Some("Failed"),
                            _ => None,
                        };
                        let label = pane.activity.as_deref().or(state);
                        let attention = crate::settings::notification_text(theme);
                        let frame = pane
                            .session
                            .and_then(|id| dashboard.previews.get(&id))
                            .cloned();
                        let painted = dashboard.painted.clone();
                        let colors = crate::settings::colors(cx).clone();
                        let terminal_bg = colors.background_hsla();
                        let weight = if !split {
                            1.
                        } else if index == 0 {
                            f32::from(tile.ratio)
                        } else {
                            f32::from(1000 - tile.ratio)
                        };
                        let compact = stacked && (height - px(3.)) * (weight / 1000.) < px(60.);
                        let label_strip = if compact && label.is_some() {
                            (width / 3.).min(px(120.))
                        } else {
                            px(0.)
                        };
                        let draw = preview::Renderer {
                            colors,
                            family: theme.mono_font_family.clone(),
                            base_size: theme.mono_font_size,
                            symbol_fallback: crate::settings::symbol_fallback(cx),
                            top_padding: if label.is_some() && !compact {
                                px(27.)
                            } else {
                                px(6.)
                            },
                            left_reserved: label_strip,
                        };
                        let has_preview = frame.is_some();
                        let description = frame.as_ref().map(|frame| {
                            frame
                                .lines
                                .iter()
                                .map(|line| {
                                    line.iter()
                                        .map(|cell| cell.text.as_str())
                                        .collect::<String>()
                                        .trim_end()
                                        .to_owned()
                                })
                                .filter(|line| !line.is_empty())
                                .collect::<Vec<_>>()
                                .join("\n")
                        });
                        let side = match (stacked, index) {
                            (true, 0) => "Top",
                            (true, _) => "Bottom",
                            (false, 0) => "Left",
                            (false, _) => "Right",
                        };
                        let mut pane_label = tile.title.clone();
                        if split {
                            pane_label.push_str(&format!(" · {side}"));
                        }
                        if let Some(activity) = &pane.activity {
                            pane_label.push_str(" · ");
                            pane_label.push_str(activity);
                        }
                        div()
                            .id(format!("dashboard-pane-{surface}"))
                            .test_support()
                            .role(Role::Button)
                            .aria_label(pane_label)
                            .aria_selected(active)
                            .relative()
                            .flex_1()
                            .flex_grow(weight)
                            .min_w_0()
                            .min_h_0()
                            .cursor_pointer()
                            .overflow_hidden()
                            .bg(terminal_bg)
                            .children(pane.session.map(|session| {
                                let thumbnail = div().absolute().inset_0().child(
                                    canvas(
                                        |_, _, _| {},
                                        move |bounds, _, window, cx| {
                                            if window.content_mask().bounds.intersects(&bounds) {
                                                let mut targets = painted.borrow_mut();
                                                if !targets.contains(&session) {
                                                    targets.push(session);
                                                }
                                                drop(targets);
                                                if let Some(frame) = &frame {
                                                    draw.paint(frame, bounds, window, cx);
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
                            .children(pane.extension.as_ref().map(|title| {
                                div()
                                    .absolute()
                                    .inset_0()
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
                            .children((!has_preview && pane.extension.is_none()).then(|| {
                                div()
                                    .absolute()
                                    .inset_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(if pane.session.is_some() && self.connected {
                                        "Waiting for preview…"
                                    } else {
                                        "Preview unavailable"
                                    })
                            }))
                            .children(label.map(|label| {
                                div()
                                    .absolute()
                                    .when(compact, |badge| {
                                        badge
                                            .left_0()
                                            .top_0()
                                            .bottom_0()
                                            .w(label_strip)
                                            .px_1()
                                            .overflow_hidden()
                                    })
                                    .when(!compact, |badge| badge.left_2().right_2().top_2())
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .child(
                                        div()
                                            .px_2()
                                            .py_0p5()
                                            .rounded_full()
                                            .bg(theme.background)
                                            .text_xs()
                                            .text_color(if pane.attention {
                                                attention
                                            } else {
                                                theme.foreground
                                            })
                                            .flex()
                                            .items_center()
                                            .gap_1()
                                            .min_w_0()
                                            .children(
                                                pane.attention
                                                    .then(|| Icon::new(IconName::BellDot).xsmall()),
                                            )
                                            .child(div().truncate().child(label.to_owned())),
                                    )
                            }))
                            .children(active.then(|| {
                                div()
                                    .absolute()
                                    .inset_0()
                                    .border_1()
                                    .border_color(theme.foreground)
                            }))
                            .on_hover(cx.listener(move |view, hovered, _, cx| {
                                if *hovered {
                                    view.highlight_dashboard(surface, false, cx);
                                }
                            }))
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.open_from_dashboard(surface, window, cx)
                            }))
                    })),
            )
            .child(
                div()
                    .absolute()
                    .right_2()
                    .bottom(px(-7.))
                    .max_w(width - px(16.))
                    .px_2()
                    .py_0p5()
                    .rounded_full()
                    .bg(theme.sidebar)
                    .border_1()
                    .border_color(theme.border)
                    .text_xs()
                    .truncate()
                    .text_color(if tile_active {
                        theme.foreground
                    } else {
                        theme.muted_foreground
                    })
                    .child(tile.title.clone()),
            )
            .into_any_element()
    }
}
