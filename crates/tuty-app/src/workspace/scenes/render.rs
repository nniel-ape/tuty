use super::{Id, MAX_SLOTS, Node, Origin, Placement, Scene, Source, WorkspaceView};
use crate::{
    settings,
    workspace::{DIVIDER_WIDTH, Divider, DividerDrag, icon_button, menus::MenuFor, split},
};
use gpui_kit::{
    assets::IconName,
    component::{
        ActiveTheme, Disableable, Icon, Sizable,
        button::Button,
        menu::{ContextMenuExt, DropdownMenu, PopupMenu, PopupMenuItem},
    },
    prelude::FluentBuilder,
    *,
};
use std::{cell::Cell, rc::Rc};
use tuty_protocol::{LayoutAction, Request, SplitAxis, Tab};

#[derive(Clone, Copy)]
enum Menu {
    Row,
    Add(Source),
    Slot(Source),
    Edit(Source),
}

#[derive(Clone, Copy)]
enum Action {
    Rename,
    Close,
    Pick(Placement),
    Original(Source),
    Remove(Source),
}

impl WorkspaceView {
    fn scene_action(
        &mut self,
        id: Id,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.menu = None;
        if self.navigation.is_some() || self.scenes.get(id).is_none() {
            return;
        }
        match action {
            Action::Rename => self.start_rename(Origin::scene(id), window, cx),
            Action::Close => self.close_scene(id, window, cx),
            _ if self.scenes.active != Some(id) => (),
            Action::Pick(placement) => self.pick_source(placement, window, cx),
            Action::Original(source) => {
                if self
                    .layout
                    .as_ref()
                    .and_then(|l| source.resolve(l))
                    .is_some()
                {
                    self.navigate(
                        Request::Layout(LayoutAction::Focus {
                            surface: source.surface,
                        }),
                        window,
                        cx,
                    );
                    if let Some(nav) = &mut self.navigation {
                        nav.requested_source = Some(source)
                    }
                }
            }
            Action::Remove(source) => {
                if let Some(scene) = self.scenes.current_mut() {
                    scene.remove(source)
                }
                self.refresh_scene(window, cx)
            }
        }
    }

    fn scene_menu(
        &self,
        id: Id,
        kind: Menu,
        cx: &Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + use<> {
        let owner = cx.weak_entity();
        move |menu, window, cx| {
            let Some(view) = owner.upgrade() else {
                return menu;
            };
            let popup = cx.entity();
            view.update(cx, |v, cx| {
                v.track_menu(MenuFor::Scene, Origin::scene(id), popup, window, cx)
            });
            let item = |title: &'static str, action: Action| {
                let owner = owner.clone();
                PopupMenuItem::new(title).on_click(move |_, w, cx| {
                    let _ = owner.update(cx, |v, cx| v.scene_action(id, action, w, cx));
                })
            };
            let menu = crate::fit_menu(menu, window);
            match kind {
                Menu::Edit(source) => {
                    if let Some(pane) = view.read(cx).panes.get(&source.surface)
                        && pane.visible
                        && pane.session == source.session
                    {
                        return crate::terminal::TerminalView::edit_menu(menu, &pane.view, cx);
                    }
                    menu
                }
                Menu::Row => menu
                    .item(item("Rename Layout", Action::Rename))
                    .item(item("Close Layout", Action::Close)),
                Menu::Add(s) => menu
                    .item(item(
                        "Add Right",
                        Action::Pick(Placement::Add(s, SplitAxis::Vertical)),
                    ))
                    .item(item(
                        "Add Below",
                        Action::Pick(Placement::Add(s, SplitAxis::Horizontal)),
                    )),
                Menu::Slot(s) => menu
                    .item(item(
                        "Replace Terminal…",
                        Action::Pick(Placement::Replace(s)),
                    ))
                    .item(
                        item("Open Original", Action::Original(s)).disabled(
                            view.read(cx)
                                .layout
                                .as_ref()
                                .and_then(|l| s.resolve(l))
                                .is_none(),
                        ),
                    )
                    .separator()
                    .item(item("Remove from Layout", Action::Remove(s))),
            }
        }
    }

    pub(in crate::workspace) fn scene_rows(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let theme = cx.theme();
        let style = &settings::current(cx).appearance;
        let height = px(f32::from(style.row_height.max(style.sidebar_size + 6)));
        let layouts = &self.scenes.tuty_layouts;
        let projects = self
            .layout
            .as_ref()
            .is_some_and(|layout| !layout.tree.workspaces.is_empty());
        layouts
            .iter()
            .enumerate()
            .map(|(index, scene)| {
                let id = scene.id;
                let selected = self.scenes.active == Some(id);
                let editing = self
                    .rename
                    .as_ref()
                    .is_some_and(|edit| edit.target.scene == Some(id));
                let row = div()
                    .id(format!("layout-{}", id.0))
                    .test_support()
                    .role(Role::TreeItem)
                    .aria_label(scene.name.clone())
                    .aria_selected(selected)
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .h(height)
                    .rounded_md()
                    .text_size(px(f32::from(style.sidebar_size)))
                    .when(selected, |row| row.bg(theme.sidebar_accent))
                    .child(
                        Icon::new(crate::workspace::Builtin::NewLayout.icon())
                            .small()
                            .text_color(theme.muted_foreground),
                    )
                    .when(editing, |row| row.child(self.rename_field(cx)))
                    .when(!editing, |row| {
                        row.cursor_pointer()
                            .hover(|row| row.bg(theme.sidebar_accent))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .truncate()
                                    .child(scene.name.clone()),
                            )
                            .on_click(cx.listener(move |v, e: &ClickEvent, w, cx| {
                                // A shortcut may have changed the selection between clicks.
                                if e.click_count() == 2 && v.scenes.active == Some(id) {
                                    v.start_rename(Origin::scene(id), w, cx)
                                } else {
                                    v.open_scene(id, w, cx)
                                }
                            }))
                    })
                    .context_menu(self.scene_menu(id, Menu::Row, cx))
                    .occlude(true);
                // Keep one direct scroll child per Layout, including the rule.
                if projects && index + 1 == layouts.len() {
                    div()
                        .child(row)
                        .child(div().mt_1().mx_1().h(px(1.)).bg(theme.sidebar_border))
                        .into_any_element()
                } else {
                    row.into_any_element()
                }
            })
            .collect()
    }

    pub(super) fn source_title(&self, tab: &Tab, source: Source, cx: &App) -> String {
        let title = if tab.automatic_title {
            self.surface_title(tab, source.surface, cx)
        } else {
            tab.name.clone()
        };
        if tab.right.is_some() {
            format!("{title} · {}", split::side(tab, source.surface))
        } else {
            title
        }
    }

    pub(in crate::workspace) fn scene_area(&self, scene: &Scene, cx: &Context<Self>) -> AnyElement {
        let Some(root) = &scene.root else {
            return div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .child(
                    Button::new("layout-first")
                        .icon(IconName::Plus)
                        .label("Add Terminal")
                        .on_click(
                            cx.listener(|v, _, w, cx| v.pick_source(Placement::First, w, cx)),
                        ),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child("Choose a running terminal from any project."),
                )
                .into_any_element();
        };
        self.scene_node(scene, root, 1, cx)
    }

    fn scene_node(
        &self,
        scene: &Scene,
        node: &Node,
        index: usize,
        cx: &Context<Self>,
    ) -> AnyElement {
        let Node::Split {
            axis,
            ratio,
            children,
        } = node
        else {
            let Node::Slot(source) = node else {
                unreachable!()
            };
            return self.scene_slot(scene, *source, cx);
        };
        let axis = *axis;
        let stacked = axis == SplitAxis::Horizontal;
        let ratio = match self.divider_preview() {
            Some(Divider::Scene {
                index: drag, ratio, ..
            }) if drag == index => ratio,
            _ => (*ratio).clamp(100, 900),
        };
        let span = Rc::new(Cell::new(px(1.)));
        let measure = span.clone();
        let part = |side: usize, weight: u16| {
            div()
                .flex_1()
                .flex_grow(f32::from(weight))
                .min_w_0()
                .min_h_0()
                .when(stacked, |d| d.w_full())
                .when(!stacked, |d| d.h_full())
                .child(self.scene_node(scene, &children[side], index * 2 + side, cx))
        };
        div()
            .size_full()
            .min_w_0()
            .min_h_0()
            .flex()
            .when(stacked, |d| d.flex_col())
            .on_children_prepainted(move |children, _, _| {
                if let (Some(a), Some(b)) = (children.first(), children.last()) {
                    measure.set(if stacked {
                        b.bottom() - a.top()
                    } else {
                        b.right() - a.left()
                    })
                }
            })
            .child(part(0, ratio))
            .child(
                div()
                    .id(format!("layout-divider-{index}"))
                    .test_support()
                    .role(Role::Splitter)
                    .aria_label("Resize layout panes")
                    .flex_shrink_0()
                    .bg(cx.theme().background)
                    .when(stacked, |d| {
                        d.w_full().h(px(DIVIDER_WIDTH)).cursor_row_resize()
                    })
                    .when(!stacked, |d| {
                        d.h_full().w(px(DIVIDER_WIDTH)).cursor_col_resize()
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |v, e: &MouseDownEvent, _, cx| {
                            v.drag = Some(DividerDrag::new(
                                Divider::Scene {
                                    index,
                                    axis,
                                    ratio,
                                    span: span.get(),
                                },
                                e,
                            ));
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    ),
            )
            .child(part(1, 1000 - ratio))
            .into_any_element()
    }

    fn scene_slot(&self, scene: &Scene, source: Source, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let focused = scene.focus == Some(source);
        let id = source.surface;
        let original = self.layout.as_ref().and_then(|l| source.resolve(l));
        let title = original
            .map(|(w, t)| {
                format!(
                    "{}  /  {}",
                    self.effective_workspace_name(w),
                    self.source_title(t, source, cx)
                )
            })
            .unwrap_or_else(|| format!("Terminal · {:.8}", source.session.to_string()));
        let pane = original
            .and_then(|_| self.panes.get(&id))
            .filter(|p| p.visible && p.session == source.session && !p.view.read(cx).exited());
        div()
            .id(format!("pane-{id}"))
            .test_support()
            .role(Role::Group)
            .aria_label(if focused {
                "Focused layout pane"
            } else {
                "Layout pane"
            })
            .size_full()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .border_1()
            .border_color(if focused {
                theme.muted_foreground
            } else {
                theme.border
            })
            .child(
                div()
                    .id(format!("layout-header-{id}"))
                    .test_support()
                    .role(Role::Group)
                    .aria_label(title.clone())
                    .flex()
                    .h(px(28.))
                    .flex_shrink_0()
                    .px_1()
                    .gap_1()
                    .items_center()
                    .bg(theme.sidebar)
                    .child(
                        div()
                            .id(format!("layout-title-{id}"))
                            .flex_1()
                            .min_w_0()
                            .pl_1()
                            .text_xs()
                            .truncate()
                            .text_color(if focused {
                                theme.foreground
                            } else {
                                theme.muted_foreground
                            })
                            .child(title)
                            .on_click(cx.listener(move |v, _, w, cx| {
                                v.focus_slot(source, cx);
                                v.restore_focus(w, cx)
                            })),
                    )
                    .child(
                        icon_button(format!("layout-add-{id}"))
                            .icon(IconName::Plus)
                            .accessibility_label("Add terminal")
                            .disabled(scene.sources().len() >= MAX_SLOTS)
                            .dropdown_menu(self.scene_menu(scene.id, Menu::Add(source), cx)),
                    )
                    .child(
                        icon_button(format!("layout-more-{id}"))
                            .icon(IconName::Ellipsis)
                            .accessibility_label("Layout pane options")
                            .dropdown_menu(self.scene_menu(scene.id, Menu::Slot(source), cx)),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .children(pane.map(|p| {
                        div()
                            .id(format!("layout-terminal-{id}"))
                            .size_full()
                            .child(p.view.clone())
                            .context_menu(self.scene_menu(scene.id, Menu::Edit(source), cx))
                            .occlude(true)
                    }))
                    .children(pane.is_none().then(|| {
                        div()
                            .id(format!("layout-closed-{id}"))
                            .test_support()
                            .role(Role::Status)
                            .aria_label("Source closed")
                            .size_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(theme.muted_foreground)
                            .text_sm()
                            .child("Source closed")
                    })),
            )
            .into_any_element()
    }
}
