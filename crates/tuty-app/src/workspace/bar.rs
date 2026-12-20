//! Window chrome places extension items. Extension views keep their own layout.
use super::{WorkspaceView, commands::Origin};
use crate::settings::{
    self,
    extension_bar::{
        BarPosition, DISPLAYS, ExtensionItem, ItemDisplay, ItemLocation, ItemVisibility, LOCATIONS,
        VISIBILITY,
    },
};
use gpui_kit::{
    assets::IconName,
    base::Selectable,
    component::{
        ActiveTheme, Icon, Sizable,
        button::{Button, ButtonVariants},
        menu::{ContextMenuExt, PopupMenuItem},
        popover::{Popover, PopoverState},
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
    PinnedOverflow,
}

#[derive(Default)]
pub(super) struct Bar {
    statuses: HashMap<ExtensionItem, (Origin, BarStatus)>,
    pub(super) popover: Option<(Origin, PopoverTrigger)>,
    overflow_item: Option<ExtensionItem>,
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
                        (shown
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
                                .update_in(cx, |host, _, cx| {
                                    if host.bar_item_origin(item) == origin
                                        && host.bar.statuses.get(&item)
                                            != Some(&(origin, status.clone()))
                                    {
                                        host.bar.statuses.insert(item, (origin, status));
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
        let status = if item.registration().1.read_status.is_some() {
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
        let preference = self.effective_bar(cx).item(item);
        let visible = match preference.visibility {
            ItemVisibility::Always => true,
            ItemVisibility::Active => focused,
            ItemVisibility::Relevant => status.relevant,
            ItemVisibility::Attention => status.attention,
            ItemVisibility::Hidden => false,
        };
        visible.then_some((status, focused))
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
        let display = if compact {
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
        let badge = status.badge.map_or(String::new(), |n| {
            let count = if n > 99 { "99+".into() } else { n.to_string() };
            if status.approximate {
                format!("~{count}")
            } else {
                count
            }
        });
        let button = Button::new(format!("extension-bar-{}", item.key()))
            .ghost()
            .small()
            .selected(active)
            .when(compact, |button| button.w(px(32.)))
            .accessibility_label(label.clone())
            .tooltip(label)
            .child(
                div()
                    .relative()
                    .flex()
                    .items_center()
                    .gap_1()
                    .children((display != ItemDisplay::Text).then(|| Icon::new(icon).small()))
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
                    .children((display == ItemDisplay::Badge && !compact).then(|| {
                        div()
                            .w(px(20.))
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
                .content(move |_, _, cx| {
                    render(&status, Self::popover_action(item, origin, &owner, cx))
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
            div()
                .id(format!("bar-item-{}", item.key()))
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
                            DISPLAYS.into_iter().fold(menu, |menu, (display, label)| {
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
                            VISIBILITY
                                .into_iter()
                                .fold(menu, |menu, (visibility, label)| {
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
                                })
                        });
                    let owner = owner.clone();
                    menu.separator()
                        .item(PopupMenuItem::new("Customize Extension Bar…").on_click(
                            move |_, window, cx| {
                                let _ =
                                    owner.update(cx, |view, cx| view.open_bar_settings(window, cx));
                            },
                        ))
                })
                .into_any_element(),
        )
    }

    pub(super) fn extension_bar(
        &self,
        position: BarPosition,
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
        let compact = vertical || window.viewport_size().width < px(510.);
        let theme = cx.theme();
        Some(
            div()
                .id("extension-bar")
                .test_support()
                .role(Role::Group)
                .aria_label("Extension Bar")
                .flex()
                .flex_shrink_0()
                .items_center()
                .when(vertical, |this| this.w(px(38.)).h_full().flex_col().py_1())
                .when(!vertical, |this| this.h(px(27.)).w_full().px_1())
                .when(position == BarPosition::Bottom, |this| this.border_t_1())
                .when(position == BarPosition::Top, |this| this.border_b_1())
                .when(position == BarPosition::Left, |this| this.border_r_1())
                .when(position == BarPosition::Right, |this| this.border_l_1())
                .border_color(theme.border)
                .bg(theme.sidebar)
                .children(
                    bar.items(ItemLocation::Leading)
                        .filter_map(|item| self.bar_item(item, anchor, compact, cx)),
                )
                .child(div().flex_1())
                .children(
                    bar.items(ItemLocation::Trailing)
                        .filter_map(|item| self.bar_item(item, anchor, compact, cx)),
                )
                .into_any_element(),
        )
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
            PopoverTrigger::PinnedOverflow => "pinned-tools-popover".into(),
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
            PopoverTrigger::PinnedOverflow => {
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

    pub(super) fn pinned_extension_items(
        &self,
        available: Pixels,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let bar = self.effective_bar(cx);
        let items: Vec<_> = bar
            .items(ItemLocation::TitleBar)
            .filter(|&item| self.item_status(item, cx).is_some())
            .collect();
        if items.is_empty() {
            return None;
        }
        let group = div()
            .ml_1()
            .pl_1()
            .border_l_1()
            .border_color(cx.theme().border)
            .flex()
            .items_center()
            .flex_shrink_0();
        if available >= px(375.) {
            return Some(
                group.children(
                    items
                        .into_iter()
                        .filter_map(|item| self.bar_item(item, Anchor::TopRight, true, cx)),
                ),
            );
        }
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
        let trigger = Button::new("pinned-extension-overflow")
            .small()
            .ghost()
            .icon(IconName::Ellipsis)
            .accessibility_label("Pinned extensions");
        Some(
            group.child(
                self.extension_popover(
                    PopoverTrigger::PinnedOverflow,
                    Anchor::TopRight,
                    trigger,
                    cx,
                )
                .content(move |_, _, cx| {
                    if let Some((item, render, status)) = &detail {
                        return render(status, Self::popover_action(*item, origin, &owner, cx));
                    }
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .children(items.iter().copied().map(|item| {
                            let owner = owner.clone();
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
                                }))
                        }))
                        .into_any_element()
                }),
            ),
        )
    }
}
