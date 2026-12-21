//! Window chrome places extension items. Extension views keep their own layout.
use super::{Builtin, WorkspaceView, commands::Origin};
use crate::settings::{
    self,
    extension_bar::{
        BarPosition, ExtensionItem, ItemDisplay, ItemLocation, ItemVisibility, LOCATIONS,
    },
};
use gpui_kit::{
    assets::IconName,
    base::Selectable,
    component::{
        ActiveTheme, Disableable, Icon, Sizable,
        button::{Button, ButtonVariants},
        menu::{ContextMenuExt, PopupMenuItem},
        popover::{Popover, PopoverState},
        scroll::ScrollableElement,
    },
    prelude::FluentBuilder,
    *,
};
use std::{collections::HashMap, rc::Rc, time::Duration};
use tuty_extension::BarStatus;
use tuty_protocol::WorkspaceId;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PopoverTrigger {
    Item(ExtensionItem),
    TitleOverflow,
    BarOverflow,
}

#[derive(Clone, Copy)]
struct BarDrag {
    workspace: Option<WorkspaceId>,
    item: ExtensionItem,
}

struct DragLabel(&'static str);

impl Render for DragLabel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .rounded_md()
            .bg(cx.theme().popover)
            .text_color(cx.theme().popover_foreground)
            .border_1()
            .border_color(cx.theme().border)
            .px_2()
            .py_1()
            .child(self.0)
    }
}

#[derive(Default)]
pub(super) struct Bar {
    statuses: HashMap<ExtensionItem, (Origin, BarStatus)>,
    pub(super) popover: Option<(Origin, PopoverTrigger)>,
    overflow_item: Option<ExtensionItem>,
    dragging: Option<BarDrag>,
}

impl Bar {
    fn close_item_popover(&mut self, item: ExtensionItem) -> bool {
        let targets_item = self.popover.is_some_and(|(_, trigger)| match trigger {
            PopoverTrigger::Item(open) => open == item,
            PopoverTrigger::TitleOverflow | PopoverTrigger::BarOverflow => {
                self.overflow_item == Some(item)
            }
        });
        if targets_item {
            self.popover = None;
            self.overflow_item = None;
        }
        targets_item
    }
}

pub(super) struct TitleControl {
    pub id: &'static str,
    pub label: &'static str,
    pub icon: IconName,
    pub command: Builtin,
}

fn visible_slots(length: Pixels, slot: Pixels, count: usize) -> usize {
    if length >= slot * count as f32 {
        return count;
    }
    ((length - px(36.)) / slot).floor().max(0.) as usize
}

fn visible_status(
    status: BarStatus,
    visibility: ItemVisibility,
    focused: bool,
) -> Option<(BarStatus, bool)> {
    let active = status.active || focused;
    let visible = match visibility {
        ItemVisibility::Always => true,
        ItemVisibility::Active => active,
        ItemVisibility::Relevant => status.relevant,
        ItemVisibility::Attention => status.attention,
        ItemVisibility::Hidden => false,
    };
    visible.then_some((status, active))
}

impl WorkspaceView {
    pub(super) fn observe_bar_status(window: &mut Window, cx: &mut Context<Self>) {
        for item in ExtensionItem::all() {
            let Some(reader) = item.registration().1.read_status.and_then(|start| start()) else {
                continue;
            };
            cx.spawn_in(window, async move |view, cx| {
                loop {
                    let query = view.update_in(cx, |host, _, cx| {
                        let preference = host.effective_bar(cx).item(item);
                        let shown = preference.location == ItemLocation::TitleBar
                            || (host.effective_bar(cx).position != BarPosition::Hidden
                                && preference.location != ItemLocation::Hidden);
                        let registration = item.registration().1;
                        let reads_status = preference.display != ItemDisplay::Icon
                            || registration.read_status_in_icon_mode;
                        (shown
                            && reads_status
                            && preference.visibility != ItemVisibility::Hidden
                            && host.bar_item_enabled(item, cx))
                        .then(|| {
                            let origin = host.bar_item_origin(item);
                            let root = host
                                .active()
                                .filter(|_| origin.workspace.is_some())
                                .map(|workspace| workspace.root.clone());
                            (origin, reader(root, cx))
                        })
                    });
                    match query {
                        Ok(Some((origin, read))) => {
                            let status = read.await;
                            if view
                                .update_in(cx, |host, window, cx| {
                                    if host.bar_item_origin(item) == origin
                                        && host.bar.statuses.get(&item)
                                            != Some(&(origin, status.clone()))
                                    {
                                        host.bar.statuses.insert(item, (origin, status));
                                        if host.item_status(item, cx).is_none()
                                            && host.bar.close_item_popover(item)
                                            && !settings::is_open(window, cx)
                                        {
                                            host.restore_focus(window, cx);
                                        }
                                        cx.notify();
                                    }
                                })
                                .is_err()
                            {
                                break;
                            }
                        }
                        Ok(None) => {}
                        Err(_) => break,
                    }
                    cx.background_executor().timer(Duration::from_secs(2)).await;
                }
            })
            .detach();
        }
    }

    pub(super) fn close_overflow_for_resize(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.bar.popover.is_some_and(|(_, trigger)| {
            matches!(
                trigger,
                PopoverTrigger::TitleOverflow | PopoverTrigger::BarOverflow
            )
        }) {
            self.bar.popover = None;
            self.bar.overflow_item = None;
            if !settings::is_open(window, cx) {
                self.restore_focus(window, cx);
            }
            cx.notify();
        }
    }

    pub(super) fn cancel_bar_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.bar.dragging.take().is_some() && cx.has_active_drag() {
            cx.stop_active_drag(window);
            cx.notify();
            return true;
        }
        false
    }

    fn bar_drop_target(
        &self,
        id: impl Into<ElementId>,
        location: ItemLocation,
        before: Option<ExtensionItem>,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let workspace = self.active().map(|active| active.id);
        div()
            .id(id)
            .drag_over::<BarDrag>(|style, _, _, cx| style.bg(cx.theme().list_active))
            .on_drop(cx.listener(move |view, drag: &BarDrag, window, cx| {
                view.bar.dragging = None;
                if drag.workspace == workspace
                    && Some(drag.item) != before
                    && view.bar_item_enabled(drag.item, cx)
                {
                    view.edit_bar_at(workspace, window, cx, |bar| {
                        bar.arrange(drag.item, location, before)
                    });
                }
                cx.notify();
            }))
    }

    fn activate_bar_item(
        &mut self,
        item: ExtensionItem,
        origin: Origin,
        toggle: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.bar_item_origin(item) != super::contributions::bar_origin(item.owner(), origin)
            || !self.bar_item_enabled(item, cx)
        {
            return;
        }
        if let Some(command) = item.registration().1.command {
            self.invoke_contribution(item.owner(), command, origin, window, cx);
        } else if let Some(workspace) = origin.workspace {
            self.open_registered_tool(item.owner(), workspace, toggle, window, cx);
        }
    }

    fn item_status(&self, item: ExtensionItem, cx: &App) -> Option<(BarStatus, bool)> {
        if !self.bar_item_enabled(item, cx) {
            return None;
        }
        let instance = self.active().and_then(|active| {
            active.surfaces().find(|&surface| {
                self.layout
                    .as_ref()
                    .and_then(|layout| layout.surface(surface))
                    .and_then(|info| info.extension.as_ref())
                    .is_some_and(|kind| kind.key == item.owner())
            })
        });
        let focused = instance.is_some_and(|id| Some(id) == self.presented_focus());
        let preference = self.effective_bar(cx).item(item);
        let registration = item.registration().1;
        let status = if registration.read_status.is_some()
            && (preference.display != ItemDisplay::Icon || registration.read_status_in_icon_mode)
        {
            self.bar
                .statuses
                .get(&item)
                .filter(|(origin, _)| *origin == self.bar_item_origin(item))
                .map_or_else(BarStatus::default, |(_, status)| status.clone())
        } else {
            self.contribution_status(item.owner(), item.key(), cx)
                .or_else(|| {
                    instance
                        .and_then(|id| self.extensions.get(&id))
                        .map(|view| view.bar_status(cx))
                })
                .unwrap_or_else(|| BarStatus {
                    relevant: true,
                    text: item.label().into(),
                    ..Default::default()
                })
        };
        visible_status(status, preference.visibility, focused)
    }

    fn open_bar_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if settings::is_open(window, cx) {
            return;
        }
        self.bar.popover = None;
        self.prepare_settings(window, cx);
        settings::show_page(Some(cx.weak_entity()), 3, window, cx);
    }

    fn edit_bar_at(
        &self,
        workspace: Option<WorkspaceId>,
        window: &mut Window,
        cx: &mut App,
        edit: impl FnOnce(&mut crate::settings::extension_bar::ExtensionBar),
    ) {
        let active = self.active();
        if active.map(|active| active.id) != workspace {
            return;
        }
        let mut panel = self.effective_bar(cx);
        edit(&mut panel);
        if let Some(root) = active.and_then(|active| active.root.to_str()) {
            settings::edit_project_bar(window, cx, root.to_owned(), panel);
        } else if workspace.is_none() {
            settings::edit_global_bar(window, cx, panel);
        }
    }

    fn bar_item(
        &self,
        item: ExtensionItem,
        anchor: Anchor,
        compact: bool,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let workspace = self.active().map(|active| active.id);
        let (status, active) = self.item_status(item, cx)?;
        let preference = self.effective_bar(cx).item(item);
        let display = if compact || !item.supports(preference.display) {
            ItemDisplay::Badge
        } else {
            preference.display
        };
        let icon = item.icon();
        let label = if status.detail.is_empty() {
            item.label().to_owned()
        } else {
            format!("{} · {}", item.label(), status.detail)
        };
        let custom = item
            .registration()
            .1
            .custom
            .filter(|_| display == ItemDisplay::Custom)
            .map(|render| render(&status));
        let badge = status.badge_text.clone().unwrap_or_else(|| {
            status.badge.map_or(String::new(), |n| {
                let count = if n > 99 { "99+".into() } else { n.to_string() };
                if status.approximate {
                    format!("~{count}")
                } else {
                    count
                }
            })
        });
        let button = Button::new(format!("extension-bar-{}", item.key()))
            .ghost()
            .small()
            .selected(active)
            .when(compact, |button| button.w(px(32.)))
            .accessibility_label(label.clone())
            .tooltip(label.clone())
            .child(
                div()
                    .relative()
                    .flex()
                    .items_center()
                    .gap_1()
                    .children(
                        (!matches!(
                            display,
                            ItemDisplay::Text | ItemDisplay::Indicator | ItemDisplay::Custom
                        ))
                        .then(|| Icon::new(icon).small()),
                    )
                    .children(
                        matches!(display, ItemDisplay::Status | ItemDisplay::Text).then(|| {
                            div().w(px(130.)).truncate().text_xs().child(
                                if status.text.is_empty() {
                                    item.label().into()
                                } else {
                                    status.text.clone()
                                },
                            )
                        }),
                    )
                    .children((display == ItemDisplay::Indicator).then(|| {
                        let percent = status.progress.map(|value| value.min(100));
                        div()
                            .id(format!("bar-progress-{}", item.key()))
                            .test_support()
                            .role(Role::Status)
                            .aria_label(match percent {
                                Some(value) if status.detail.is_empty() => {
                                    format!("{} {value}%", item.label())
                                }
                                _ => label.clone(),
                            })
                            .w(px(32.))
                            .h(px(4.))
                            .rounded_full()
                            .bg(cx.theme().border)
                            .children(percent.map(|value| {
                                div()
                                    .w(px(32. * f32::from(value) / 100.))
                                    .h_full()
                                    .rounded_full()
                                    .bg(cx.theme().primary)
                            }))
                    }))
                    .children(custom.map(|element| {
                        div()
                            .w(px(130.))
                            .h(px(20.))
                            .overflow_hidden()
                            .child(element)
                    }))
                    .children((display == ItemDisplay::Badge && !compact).then(|| {
                        div()
                            .w(px(if status.badge_text.is_some() {
                                30.
                            } else {
                                20.
                            }))
                            .text_xs()
                            .text_center()
                            .child(badge.clone())
                    }))
                    .children((compact && !badge.is_empty()).then(|| {
                        div()
                            .absolute()
                            .right(px(-5.))
                            .bottom(px(-4.))
                            .text_size(px(8.))
                            .line_height(px(9.))
                            .px_0p5()
                            .rounded_sm()
                            .bg(cx.theme().sidebar)
                            .child(badge)
                    }))
                    .children(status.attention.then(|| {
                        div()
                            .absolute()
                            .top_0()
                            .right_0()
                            .size(px(5.))
                            .rounded_full()
                            .bg(cx.theme().primary)
                    })),
            );
        let origin = self.origin();
        let opened = if let Some(render) = item.registration().1.popover {
            let owner = cx.weak_entity();
            self.extension_popover(PopoverTrigger::Item(item), anchor, button, cx)
                .content(move |_, window, cx| {
                    render(
                        &status,
                        Self::popover_action(item, origin, &owner, cx),
                        Self::popover_workspace(item, origin, &owner),
                        window,
                        cx,
                    )
                })
                .into_any_element()
        } else {
            button
                .on_click(cx.listener(move |view, _, window, cx| {
                    view.activate_bar_item(item, origin, true, window, cx);
                }))
                .into_any_element()
        };
        let owner = cx.weak_entity();
        Some(
            self.bar_drop_target(
                format!("bar-item-{}", item.key()),
                preference.location,
                Some(item),
                cx,
            )
            .on_drag(BarDrag { workspace, item }, {
                let owner = owner.clone();
                move |drag, _, _, cx| {
                    let _ = owner.update(cx, |view, cx| {
                        view.bar.dragging = Some(*drag);
                        cx.notify();
                    });
                    cx.new(|_| DragLabel(drag.item.label()))
                }
            })
            .child(opened)
            .context_menu(move |menu, window, cx| {
                let mut menu = menu;
                for (location, title) in LOCATIONS {
                    let title = match location {
                        ItemLocation::Hidden => "Hide from Extension Bar".into(),
                        _ => format!("Move to {title}"),
                    };
                    let owner = owner.clone();
                    menu = menu.item(
                        PopupMenuItem::new(title)
                            .checked(preference.location == location)
                            .on_click(move |_, window, cx| {
                                let _ = owner.update(cx, |view, cx| {
                                    view.edit_bar_at(workspace, window, cx, |bar| {
                                        bar.arrange(item, location, None)
                                    })
                                });
                            }),
                    );
                }
                let display_owner = owner.clone();
                let visibility_owner = owner.clone();
                let menu = menu
                    .submenu("Display", window, cx, move |menu, _, _| {
                        item.displays()
                            .into_iter()
                            .fold(menu, |menu, (display, label)| {
                                let owner = display_owner.clone();
                                menu.item(
                                    PopupMenuItem::new(label)
                                        .checked(display == preference.display)
                                        .on_click(move |_, window, cx| {
                                            let _ = owner.update(cx, |view, cx| {
                                                view.edit_bar_at(workspace, window, cx, |bar| {
                                                    bar.item_mut(item).display = display
                                                })
                                            });
                                        }),
                                )
                            })
                    })
                    .submenu("Visibility", window, cx, move |menu, _, _| {
                        item.visibilities(preference.display).into_iter().fold(
                            menu,
                            |menu, (visibility, label)| {
                                let owner = visibility_owner.clone();
                                menu.item(
                                    PopupMenuItem::new(label)
                                        .checked(visibility == preference.visibility)
                                        .on_click(move |_, window, cx| {
                                            let _ = owner.update(cx, |view, cx| {
                                                view.edit_bar_at(workspace, window, cx, |bar| {
                                                    bar.item_mut(item).visibility = visibility
                                                })
                                            });
                                        }),
                                )
                            },
                        )
                    });
                let owner = owner.clone();
                menu.separator()
                    .item(PopupMenuItem::new("Customize Extension Bar…").on_click(
                        move |_, window, cx| {
                            let _ = owner.update(cx, |view, cx| view.open_bar_settings(window, cx));
                        },
                    ))
            })
            .into_any_element(),
        )
    }

    pub(super) fn extension_bar(
        &self,
        position: BarPosition,
        sidebar: Option<Pixels>,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let bar = self.effective_bar(cx);
        if bar.position != position || position == BarPosition::Hidden {
            return None;
        }
        let vertical = matches!(position, BarPosition::Left | BarPosition::Right);
        let anchor = match position {
            BarPosition::Bottom => Anchor::BottomLeft,
            BarPosition::Top => Anchor::TopLeft,
            BarPosition::Left => Anchor::LeftCenter,
            BarPosition::Right => Anchor::RightCenter,
            BarPosition::Hidden => return None,
        };
        let groups = [ItemLocation::Leading, ItemLocation::Trailing];
        let mut visible: Vec<_> = groups
            .into_iter()
            .flat_map(|location| bar.items(location))
            .filter(|&item| self.item_status(item, cx).is_some())
            .collect();
        let size = window.viewport_size();
        let width = size.width - sidebar.unwrap_or_default();
        let length = if vertical {
            size.height - px(super::TITLE_BAR_HEIGHT + 32.)
        } else {
            width - px(36.)
        };
        let expanded_width: f32 = visible
            .iter()
            .map(|&item| match bar.item(item).display {
                ItemDisplay::Status | ItemDisplay::Text | ItemDisplay::Custom => 164.,
                ItemDisplay::Indicator => 50.,
                ItemDisplay::Icon | ItemDisplay::Badge => 44.,
            })
            .sum();
        let compact = vertical || width < px(510.) || length < px(expanded_width);
        let capacity = visible_slots(length, px(34.), visible.len()).min(visible.len());
        let overflow = visible.split_off(capacity);
        let group = |location, id, label| {
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .when(vertical, |this| this.w_full().flex_col())
                .when(!vertical, |this| this.h_full())
                .children(
                    visible
                        .iter()
                        .copied()
                        .filter(|&item| bar.item(item).location == location)
                        .filter_map(|item| self.bar_item(item, anchor, compact, cx)),
                )
                .child(
                    self.bar_drop_target(id, location, None, cx)
                        .test_support()
                        .role(Role::Group)
                        .aria_label(label)
                        .when(vertical, |this| this.w_full().h(px(14.)))
                        .when(!vertical, |this| this.w(px(14.)).h_full()),
                )
        };
        let theme = cx.theme();
        let thickness = bar.density.thickness(vertical);
        let extensions = div()
            .id("extension-bar")
            .test_support()
            .role(Role::Group)
            .aria_label("Extension Bar")
            .flex()
            .flex_shrink_0()
            .items_center()
            .when(vertical, |this| {
                this.w(thickness).h_full().flex_col().py_1()
            })
            .when(!vertical, |this| this.h(thickness).px_1())
            .when(!vertical && sidebar.is_none(), |this| this.w_full())
            .when(sidebar.is_some(), |this| this.flex_1().min_w_0())
            .when(position == BarPosition::Bottom, |this| this.border_t_1())
            .when(position == BarPosition::Top, |this| this.border_b_1())
            .when(position == BarPosition::Left, |this| this.border_r_1())
            .when(position == BarPosition::Right, |this| this.border_l_1())
            .border_color(theme.border)
            .bg(theme.sidebar)
            .child(group(
                ItemLocation::Leading,
                "drop-bar-leading",
                "Drop in Leading",
            ))
            .child(div().flex_1())
            .child(group(
                ItemLocation::Trailing,
                "drop-bar-trailing",
                "Drop in Trailing",
            ))
            .children((!overflow.is_empty()).then(|| {
                self.overflow_menu(
                    PopoverTrigger::BarOverflow,
                    overflow,
                    Vec::new(),
                    anchor,
                    cx,
                )
            }))
            .into_any_element();
        Some(match sidebar {
            Some(width) => div()
                .flex()
                .flex_shrink_0()
                .bg(theme.sidebar)
                .child(
                    self.sidebar_actions(cx)
                        .relative()
                        .w(width)
                        .h(thickness)
                        .text_color(theme.sidebar_foreground)
                        .border_t_1()
                        .border_color(theme.border)
                        .child(
                            div()
                                .absolute()
                                .right_0()
                                .top_0()
                                .bottom_0()
                                .w(px(1.))
                                .bg(theme.sidebar_border),
                        ),
                )
                .child(extensions)
                .into_any_element(),
            None => extensions,
        })
    }

    fn extension_popover(
        &self,
        trigger: PopoverTrigger,
        anchor: Anchor,
        button: Button,
        cx: &Context<Self>,
    ) -> Popover {
        let owner = cx.weak_entity();
        let current = (self.popover_origin(trigger), trigger);
        Popover::new(match trigger {
            PopoverTrigger::Item(item) => format!("{}-bar-popover", item.key()),
            PopoverTrigger::TitleOverflow => "pinned-tools-popover".into(),
            PopoverTrigger::BarOverflow => "extension-items-overflow".into(),
        })
        .anchor(anchor)
        .arrow(true)
        .open(self.bar.popover == Some(current))
        .on_open_change(move |open, _, cx| {
            let _ = owner.update(cx, |view, cx| {
                if (*open && view.popover_origin(trigger) == current.0)
                    || (!*open && view.bar.popover == Some(current))
                {
                    view.bar.popover = open.then_some(current);
                    view.bar.overflow_item = None;
                    cx.notify();
                }
            });
        })
        .trigger(button)
    }

    fn popover_origin(&self, trigger: PopoverTrigger) -> Origin {
        match trigger {
            PopoverTrigger::Item(item) => self.bar_item_origin(item),
            PopoverTrigger::TitleOverflow | PopoverTrigger::BarOverflow => {
                let origin = self.origin();
                Origin {
                    workspace: origin.workspace,
                    tab: origin.tab,
                    ..Origin::default()
                }
            }
        }
    }

    pub(super) fn revalidate_bar_popover(&mut self) {
        if self
            .bar
            .popover
            .is_some_and(|(origin, trigger)| self.popover_origin(trigger) != origin)
        {
            self.bar.popover = None;
            self.bar.overflow_item = None;
        }
    }

    fn popover_workspace(
        item: ExtensionItem,
        origin: Origin,
        owner: &WeakEntity<Self>,
    ) -> tuty_extension::BarWorkspace {
        let owner = owner.clone();
        Rc::new(move |cx| {
            let view = owner.upgrade()?;
            let view = view.read(cx);
            let active = view.active()?;
            let is_open = view.bar.popover.is_some_and(|(_, trigger)| match trigger {
                PopoverTrigger::Item(open) => open == item,
                PopoverTrigger::TitleOverflow | PopoverTrigger::BarOverflow => {
                    view.bar.overflow_item == Some(item)
                }
            });
            if !is_open
                || !view.connected
                || view.navigation.is_some()
                || view.confirming
                || Some(active.id) != origin.workspace
                || view.bar_item_origin(item)
                    != super::contributions::bar_origin(item.owner(), origin)
                || !view.bar_item_enabled(item, cx)
            {
                return None;
            }
            Some(tuty_extension::BarWorkspaceState {
                root: active.root.clone(),
                drafts: view
                    .extensions
                    .values()
                    .flat_map(|instance| instance.draft_paths(cx))
                    .collect(),
            })
        })
    }

    fn popover_action(
        item: ExtensionItem,
        origin: Origin,
        owner: &WeakEntity<Self>,
        cx: &Context<PopoverState>,
    ) -> tuty_extension::BarAction {
        let owner = owner.clone();
        let state = cx.weak_entity();
        Rc::new(move |window, cx| {
            let _ = state.update(cx, |state, cx| state.dismiss(window, cx));
            let _ = owner.update(cx, |host, cx| {
                host.activate_bar_item(item, origin, false, window, cx)
            });
        })
    }

    pub(super) fn title_bar_controls(
        &self,
        available: Pixels,
        controls: Vec<TitleControl>,
        cx: &Context<Self>,
    ) -> Div {
        let bar = self.effective_bar(cx);
        let mut pinned: Vec<_> = bar
            .items(ItemLocation::TitleBar)
            .filter(|&item| self.item_status(item, cx).is_some())
            .collect();
        // Keep a readable title and the workspace return button within the chrome.
        let budget = (available - px(200.)).max(px(0.));
        let slots = visible_slots(budget, px(36.), pinned.len() + controls.len());
        let system_slots = slots.min(controls.len());
        let hidden_pins = pinned.split_off(slots.saturating_sub(system_slots).min(pinned.len()));
        let mut controls = controls;
        let hidden_controls = controls.split_off(system_slots);
        let show_separator =
            !pinned.is_empty() || self.bar.dragging.is_some_and(|_| cx.has_active_drag());
        div()
            .flex()
            .items_center()
            .flex_shrink_0()
            .gap_1()
            .child(
                self.bar_drop_target("drop-title-bar", ItemLocation::TitleBar, None, cx)
                    .test_support()
                    .role(Role::Group)
                    .aria_label("Drop in Title Bar")
                    .w(px(14.))
                    .h(px(24.)),
            )
            .children(
                pinned
                    .into_iter()
                    .filter_map(|item| self.bar_item(item, Anchor::TopRight, true, cx)),
            )
            .children((show_separator && !controls.is_empty()).then(|| {
                div()
                    .h(px(17.))
                    .border_l_1()
                    .border_color(cx.theme().border)
            }))
            .children(controls.into_iter().map(|control| {
                self.tool(control.id, control.icon, control.label, control.command, cx)
            }))
            .children(
                (!hidden_pins.is_empty() || !hidden_controls.is_empty()).then(|| {
                    self.overflow_menu(
                        PopoverTrigger::TitleOverflow,
                        hidden_pins,
                        hidden_controls,
                        Anchor::TopRight,
                        cx,
                    )
                }),
            )
    }

    fn overflow_menu(
        &self,
        trigger: PopoverTrigger,
        items: Vec<ExtensionItem>,
        controls: Vec<TitleControl>,
        anchor: Anchor,
        cx: &Context<Self>,
    ) -> Popover {
        let owner = cx.weak_entity();
        let origin = self.origin();
        let detail = self
            .bar
            .overflow_item
            .filter(|item| items.contains(item))
            .and_then(|item| {
                let render = item.registration().1.popover?;
                Some((item, render, self.item_status(item, cx)?.0))
            });
        let (id, label) = match trigger {
            PopoverTrigger::TitleOverflow => {
                ("pinned-extension-overflow", "More title bar actions")
            }
            _ => ("extension-bar-overflow", "More extension items"),
        };
        let button = Button::new(id)
            .small()
            .ghost()
            .icon(IconName::Ellipsis)
            .accessibility_label(label);
        self.extension_popover(trigger, anchor, button, cx)
            .content(move |_, window, cx| {
                if let Some((item, render, status)) = &detail {
                    return render(
                        status,
                        Self::popover_action(*item, origin, &owner, cx),
                        Self::popover_workspace(*item, origin, &owner),
                        window,
                        cx,
                    );
                }
                div()
                    .id("overflow-menu-scroll")
                    .test_support()
                    .role(Role::Group)
                    .aria_label(label)
                    .max_h((window.viewport_size().height - px(64.)).max(px(28.)))
                    .overflow_y_scrollbar()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(items.iter().copied().map(|item| {
                        let owner = owner.clone();
                        let drag_owner = owner.clone();
                        let popover = cx.weak_entity();
                        div()
                            .id(format!("overflow-drag-{}", item.key()))
                            .on_drag(
                                BarDrag {
                                    workspace: origin.workspace,
                                    item,
                                },
                                move |drag, _, window, cx| {
                                    let _ =
                                        popover.update(cx, |state, cx| state.dismiss(window, cx));
                                    let _ = drag_owner.update(cx, |view, cx| {
                                        view.bar.popover = None;
                                        view.bar.overflow_item = None;
                                        view.bar.dragging = Some(*drag);
                                        cx.notify();
                                    });
                                    cx.new(|_| DragLabel(drag.item.label()))
                                },
                            )
                            .child(
                                Button::new(format!("overflow-{}", item.key()))
                                    .small()
                                    .ghost()
                                    .label(item.label())
                                    .on_click(cx.listener(move |state, _, window, cx| {
                                        let has_popover = item.registration().1.popover.is_some();
                                        if !has_popover {
                                            state.dismiss(window, cx);
                                        }
                                        let _ = owner.update(cx, |view, cx| {
                                            if view.bar_item_origin(item)
                                                == super::contributions::bar_origin(
                                                    item.owner(),
                                                    origin,
                                                )
                                                && view.bar_item_enabled(item, cx)
                                            {
                                                if has_popover {
                                                    view.bar.overflow_item = Some(item);
                                                    cx.notify();
                                                } else {
                                                    view.activate_bar_item(
                                                        item, origin, true, window, cx,
                                                    );
                                                }
                                            }
                                        });
                                    })),
                            )
                    }))
                    .children(
                        (!controls.is_empty() && !items.is_empty())
                            .then(|| div().border_t_1().border_color(cx.theme().border)),
                    )
                    .children(controls.iter().map(|control| {
                        let owner = owner.clone();
                        let action = control.command;
                        let available = owner
                            .upgrade()
                            .is_some_and(|view| view.read(cx).available_at(action, origin, cx));
                        Button::new(format!("overflow-{}", control.id))
                            .small()
                            .ghost()
                            .label(control.label)
                            .disabled(!available)
                            .on_click(cx.listener(move |state, _, window, cx| {
                                state.dismiss(window, cx);
                                let _ = owner.update(cx, |view, cx| {
                                    if view.origin() == origin {
                                        view.perform(action, window, cx);
                                    }
                                });
                            }))
                    }))
                    .into_any_element()
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Bar, ExtensionItem, ItemVisibility, Origin, PopoverTrigger, visible_slots, visible_status,
    };

    #[test]
    fn disappearing_item_clears_its_direct_and_overflow_popover_state() {
        let item = ExtensionItem::Git;
        for trigger in [
            PopoverTrigger::Item(item),
            PopoverTrigger::TitleOverflow,
            PopoverTrigger::BarOverflow,
        ] {
            let mut bar = Bar {
                popover: Some((Origin::default(), trigger)),
                overflow_item: (!matches!(trigger, PopoverTrigger::Item(_))).then_some(item),
                ..Bar::default()
            };
            assert!(!bar.close_item_popover(ExtensionItem::Editor));
            assert!(bar.close_item_popover(item));
            assert!(bar.popover.is_none());
            assert!(bar.overflow_item.is_none());
        }
    }
    use gpui_kit::px;
    use tuty_extension::BarStatus;

    #[test]
    fn when_active_accepts_indicator_activity_and_surface_focus() {
        let mut status = BarStatus::default();
        assert!(visible_status(status.clone(), ItemVisibility::Active, false).is_none());
        assert!(
            visible_status(status.clone(), ItemVisibility::Active, true)
                .unwrap()
                .1
        );
        status.active = true;
        assert!(
            visible_status(status.clone(), ItemVisibility::Active, false)
                .unwrap()
                .1
        );
        assert!(visible_status(status, ItemVisibility::Hidden, false).is_none());
    }

    #[test]
    fn overflow_reserves_a_slot_only_when_needed() {
        assert_eq!(visible_slots(px(108.), px(36.), 3), 3);
        assert_eq!(visible_slots(px(107.), px(36.), 3), 1);
        assert_eq!(visible_slots(px(36.), px(36.), 3), 0);
        assert_eq!(visible_slots(px(36.), px(36.), 1), 1);
    }
}
