//! Read-only overview of tabs. A preview never controls its terminal session.
use super::WorkspaceView;
use gpui_kit::{
    assets::IconName,
    base::Selectable,
    component::{
        ActiveTheme, Disableable, Icon, Sizable,
        button::{Button, ButtonVariants},
        input::{Input, InputState},
        scroll::ScrollableElement,
    },
    *,
};
use std::{cell::RefCell, collections::HashMap, rc::Rc, time::Duration};
use tuty_protocol::{
    LayoutAction, Preview, Request, Response, SessionId, Status, SurfaceId, TabId, WorkspaceId,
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
    page: usize,
    selected: Option<SurfaceId>,
    previews: HashMap<SessionId, Preview>,
    status: HashMap<SessionId, Status>,
    painted: Rc<RefCell<Vec<SessionId>>>,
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
    panes: Vec<PreviewPane>,
}

#[derive(Clone)]
struct PreviewPane {
    surface: SurfaceId,
    session: Option<SessionId>,
    title: String,
    attention: bool,
}

const PAGE_SIZE: usize = 6;
const MAX_VISIBLE_PANES: usize = 12;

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
        let subscription = cx.observe(&search, |view, _, cx| {
            if let Some(dashboard) = &mut view.dashboard {
                dashboard.page = 0;
                dashboard.selected = None;
                cx.notify();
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
            loop {
                let targets = view.update_in(cx, |host, _, _| {
                    let dashboard = host.dashboard.as_ref()?;
                    let targets = dashboard
                        .painted
                        .borrow()
                        .iter()
                        .copied()
                        .take(MAX_VISIBLE_PANES)
                        .map(|id| {
                            (
                                id,
                                dashboard.previews.get(&id).map(|preview| preview.revision),
                            )
                        })
                        .collect::<Vec<_>>();
                    Some(targets)
                });
                let Ok(Some(targets)) = targets else {
                    break;
                };
                let visible: Vec<_> = targets.iter().map(|(id, _)| *id).collect();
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
                                    Ok(Response::Preview(frame)) => Some((id, frame)),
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
                            dashboard.previews.retain(|id, _| visible.contains(id));
                            dashboard.previews.extend(previews);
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
            page: 0,
            selected: self.active().and_then(|workspace| workspace.focused()),
            previews: HashMap::new(),
            status: HashMap::new(),
            painted: Rc::new(RefCell::new(Vec::new())),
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
        let query = dashboard.search.read(cx).value().trim().to_lowercase();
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
                if !title.to_lowercase().contains(&query)
                    && !self
                        .effective_workspace_name(workspace)
                        .to_lowercase()
                        .contains(&query)
                {
                    return None;
                }
                let panes = tab
                    .surfaces()
                    .filter_map(|surface| {
                        let info = layout.surface(surface)?;
                        let title = info.extension.as_ref().map_or_else(
                            || {
                                info.session
                                    .and_then(|id| layout.activity.get(&id))
                                    .and_then(|activity| activity.status.clone())
                                    .unwrap_or_else(|| "Terminal".into())
                            },
                            |kind| kind.title.clone(),
                        );
                        let attention = info
                            .session
                            .and_then(|id| layout.activity.get(&id))
                            .is_some_and(|activity| activity.notification.is_some());
                        Some(PreviewPane {
                            surface,
                            session: info.session,
                            title,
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
        let Some(workspace) = self
            .layout
            .as_ref()
            .and_then(|layout| {
                layout.tree.workspaces.iter().find(|workspace| {
                    workspace
                        .tabs()
                        .any(|tab| tab.surfaces().any(|id| id == surface))
                })
            })
            .map(|workspace| workspace.id)
        else {
            return;
        };
        self.dismiss_dashboard(cx);
        self.hide_scratch(window, cx);
        self.fullscreen.remove(&workspace);
        self.navigate(Request::Layout(LayoutAction::Focus { surface }), window, cx);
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
        match event.keystroke.key.as_str() {
            "escape" => self.toggle_dashboard(window, cx),
            "up" | "down" | "enter" | "pageup" | "pagedown" => {
                if event.keystroke.modifiers.modified() {
                    return false;
                }
                let tiles = self.dashboard_tiles(dashboard, cx);
                let current = dashboard.selected;
                let pages = tiles.len().div_ceil(PAGE_SIZE).max(1);
                let page = dashboard.page.min(pages - 1);
                let dashboard = self.dashboard.as_mut().expect("dashboard is open");
                match event.keystroke.key.as_str() {
                    "pageup" | "pagedown" => {
                        dashboard.page = if event.keystroke.key == "pageup" {
                            page.saturating_sub(1)
                        } else {
                            (page + 1).min(pages - 1)
                        };
                        dashboard.selected = None;
                    }
                    key => {
                        let visible = tiles
                            .iter()
                            .skip(page * PAGE_SIZE)
                            .take(PAGE_SIZE)
                            .flat_map(|tile| tile.panes.iter().map(|pane| pane.surface))
                            .collect::<Vec<_>>();
                        let Some(first) = visible.first().copied() else {
                            return true;
                        };
                        let index = current
                            .and_then(|id| visible.iter().position(|&surface| surface == id));
                        if key == "enter" {
                            self.open_from_dashboard(
                                index.map_or(first, |index| visible[index]),
                                window,
                                cx,
                            );
                        } else {
                            let backward = key == "up";
                            let index =
                                index.map_or(if backward { visible.len() - 1 } else { 0 }, |i| {
                                    (i + if backward { visible.len() - 1 } else { 1 })
                                        % visible.len()
                                });
                            dashboard.selected = Some(visible[index]);
                        }
                    }
                }
                cx.notify();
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
        let pages = tiles.len().div_ceil(PAGE_SIZE).max(1);
        let page = dashboard.page.min(pages - 1);
        let theme = cx.theme();
        let width = (window.viewport_size().width - px(36.)).clamp(px(140.), px(278.));
        let visible = &tiles[page * PAGE_SIZE..tiles.len().min((page + 1) * PAGE_SIZE)];
        let mut sections: Vec<(WorkspaceId, &str, Vec<&Tile>)> = Vec::new();
        for tile in visible {
            if let Some((id, _, tiles)) = sections.last_mut()
                && *id == tile.workspace
            {
                tiles.push(tile);
            } else {
                sections.push((tile.workspace, &tile.project, vec![tile]));
            }
        }
        let selected = dashboard
            .selected
            .filter(|surface| {
                visible
                    .iter()
                    .any(|tile| tile.panes.iter().any(|pane| pane.surface == *surface))
            })
            .or_else(|| visible.first()?.panes.first().map(|pane| pane.surface));
        dashboard.painted.borrow_mut().clear();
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
                    .p_3()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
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
                                            dashboard.current_workspace =
                                                !dashboard.current_workspace;
                                            dashboard.page = 0;
                                            dashboard.selected = None;
                                        }
                                        view.restore_focus(window, cx);
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("dismiss-dashboard")
                                    .small()
                                    .ghost()
                                    .icon(IconName::X)
                                    .accessibility_label("Close Dashboard")
                                    .on_click(cx.listener(|view, _, window, cx| {
                                        view.toggle_dashboard(window, cx)
                                    })),
                            ),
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
                                            dashboard.page = 0;
                                            dashboard.selected = None;
                                        }
                                        view.restore_focus(window, cx);
                                        cx.notify();
                                    }))
                            }),
                        ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scrollbar()
                            .children(tiles.is_empty().then(|| {
                                div()
                                    .p_4()
                                    .text_color(theme.muted_foreground)
                                    .child("No matching tabs")
                            }))
                            .children(sections.into_iter().map(|(workspace, name, tiles)| {
                                div()
                                    .id(format!("dashboard-project-{workspace}"))
                                    .w_full()
                                    .pb_4()
                                    .child(
                                        div()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .pb_1()
                                            .child(name.to_owned()),
                                    )
                                    .child(div().flex().flex_wrap().gap_2().children(
                                        tiles.into_iter().map(|tile| {
                                            self.dashboard_tile(
                                                tile, dashboard, selected, width, cx,
                                            )
                                        }),
                                    ))
                            })),
                    )
                    .children((pages > 1).then(|| {
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .children([(false, "Previous"), (true, "Next")].map(
                                |(forward, label)| {
                                    Button::new(format!("dashboard-page-{label}"))
                                        .small()
                                        .outline()
                                        .label(label)
                                        .disabled(if forward {
                                            page + 1 >= pages
                                        } else {
                                            page == 0
                                        })
                                        .on_click(cx.listener(move |view, _, window, cx| {
                                            if let Some(dashboard) = &mut view.dashboard {
                                                dashboard.page = if forward {
                                                    page + 1
                                                } else {
                                                    page.saturating_sub(1)
                                                };
                                                dashboard.selected = None;
                                            }
                                            view.restore_focus(window, cx);
                                            cx.notify();
                                        }))
                                },
                            ))
                            .child(format!("{} / {pages}", page + 1))
                    })),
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
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        div()
            .id(format!("dashboard-tab-{}", tile.tab))
            .test_support()
            .role(Role::Group)
            .aria_label(tile.title.clone())
            .w(width)
            .flex_shrink_0()
            .rounded_md()
            .overflow_hidden()
            .border_1()
            .border_color(theme.border)
            .bg(theme.sidebar)
            .child(div().px_2().py_1().truncate().child(tile.title.clone()))
            .child(
                div()
                    .flex()
                    .w_full()
                    .children(tile.panes.iter().enumerate().map(|(index, pane)| {
                        let surface = pane.surface;
                        let active = selected == Some(surface);
                        let ratio = f32::from(tile.ratio) / 1000.;
                        let fraction = if tile.panes.len() == 1 {
                            1.
                        } else if index == 0 {
                            ratio
                        } else {
                            1. - ratio
                        };
                        let status = pane.session.and_then(|id| dashboard.status.get(&id));
                        let painted = dashboard.painted.clone();
                        let title = pane.title.clone();
                        div()
                            .id(format!("dashboard-pane-{surface}"))
                            .test_support()
                            .role(Role::Button)
                            .aria_label(format!("{} · {title}", tile.title))
                            .aria_selected(active)
                            .w(relative(fraction))
                            .min_w_0()
                            .h(px(105.))
                            .relative()
                            .cursor_pointer()
                            .overflow_hidden()
                            .border_1()
                            .border_color(if active { theme.primary } else { theme.border })
                            .bg(theme.background)
                            .children(pane.session.map(|session| {
                                canvas(
                                    |_, _, _| {},
                                    move |bounds, _, window, _| {
                                        if window.content_mask().bounds.intersects(&bounds) {
                                            let mut painted = painted.borrow_mut();
                                            if !painted.contains(&session) {
                                                painted.push(session);
                                            }
                                        }
                                    },
                                )
                                .absolute()
                                .inset_0()
                            }))
                            .child(
                                div()
                                    .flex()
                                    .gap_1()
                                    .min_w_0()
                                    .items_center()
                                    .px_1()
                                    .children(pane.attention.then(|| {
                                        Icon::new(IconName::BellDot)
                                            .xsmall()
                                            .text_color(theme.primary)
                                    }))
                                    .children(
                                        matches!(
                                            status,
                                            Some(Status::Exited { .. } | Status::Failed { .. })
                                        )
                                        .then(|| Icon::new(IconName::CircleStop).xsmall()),
                                    )
                                    .child(div().truncate().text_xs().child(title)),
                            )
                            .children(pane.session.and_then(|id| dashboard.previews.get(&id)).map(
                                |frame| {
                                    let description = frame
                                        .lines
                                        .iter()
                                        .map(|line| {
                                            let text: String = line
                                                .iter()
                                                .map(|cell| cell.text.as_str())
                                                .collect();
                                            text.trim_end().to_owned()
                                        })
                                        .filter(|line| !line.is_empty())
                                        .collect::<Vec<_>>()
                                        .join("\n");
                                    preview(frame)
                                        .id(format!("dashboard-thumbnail-{surface}"))
                                        .test_support()
                                        .role(Role::Group)
                                        .aria_label(description)
                                },
                            ))
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.open_from_dashboard(surface, window, cx)
                            }))
                    })),
            )
            .into_any_element()
    }
}

fn preview(preview: &Preview) -> Div {
    div()
        .px_1()
        .overflow_hidden()
        .font_family("Menlo")
        .text_size(px(7.))
        .line_height(px(9.))
        .children(preview.lines.iter().map(|line| {
            div().flex().h(px(9.)).children(line.iter().map(|cell| {
                div()
                    .flex_shrink_0()
                    .w(px(4.22 * f32::from(cell.width)))
                    .h_full()
                    .text_color(crate::terminal::color(cell.foreground))
                    .bg(crate::terminal::color(cell.background))
                    .child(cell.text.clone())
            }))
        }))
}
