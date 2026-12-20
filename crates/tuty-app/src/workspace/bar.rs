//! Window chrome places extension items. Extension views keep their own layout.
use super::{Builtin, WorkspaceView};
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
use std::time::Duration;
use tuty_extension::BarStatus;
use tuty_protocol::WorkspaceId;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PopoverTrigger {
    Git,
    PinnedOverflow,
}

#[derive(Default)]
pub(super) struct Bar {
    git: Option<(WorkspaceId, BarStatus)>,
    pub(super) popover: Option<(WorkspaceId, PopoverTrigger)>,
    overflow_git: bool,
}

impl WorkspaceView {
    pub(super) fn observe_bar_status(window: &mut Window, cx: &mut Context<Self>) {
        let Ok(reader) = tuty_git::BarReader::start() else {
            return;
        };
        cx.spawn_in(window, async move |view, cx| {
            loop {
                let query = view.update_in(cx, |host, _, cx| {
                    let workspace = host.active()?;
                    let bar = host.effective_bar(cx);
                    let git = bar.git;
                    let shown = git.location == ItemLocation::TitleBar
                        || (bar.position != BarPosition::Hidden
                            && git.location != ItemLocation::Hidden);
                    (shown
                        && git.visibility != ItemVisibility::Hidden
                        && host.extension_enabled(workspace, ExtensionItem::Git, cx))
                    .then(|| (workspace.id, workspace.root.clone()))
                });
                match query {
                    Ok(Some((workspace, root))) => {
                        let status = reader.read(root).await.unwrap_or_default();
                        if view
                            .update_in(cx, |host, _, cx| {
                                if host.active().is_some_and(|active| active.id == workspace)
                                    && host.bar.git.as_ref() != Some(&(workspace, status.clone()))
                                {
                                    host.bar.git = Some((workspace, status));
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

    fn item_status(&self, item: ExtensionItem, cx: &App) -> Option<(BarStatus, bool)> {
        let active = self.active()?;
        let instance = active.surfaces().find(|&surface| {
            self.layout
                .as_ref()
                .and_then(|layout| layout.surface(surface))
                .and_then(|info| info.extension.as_ref())
                .is_some_and(|kind| kind.key == item.key())
        });
        let focused = instance.is_some_and(|id| Some(id) == self.presented_focus());
        let status = match item {
            ExtensionItem::Editor => instance
                .and_then(|id| self.extensions.get(&id))
                .map_or_else(
                    || BarStatus {
                        relevant: true,
                        text: "Editor".into(),
                        ..Default::default()
                    },
                    |view| view.bar_status(cx),
                ),
            ExtensionItem::Git => self
                .bar
                .git
                .as_ref()
                .filter(|(workspace, _)| *workspace == active.id)
                .map_or_else(BarStatus::default, |(_, status)| status.clone()),
        };
        if !self.extension_enabled(active, item, cx) {
            return None;
        }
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
        workspace: WorkspaceId,
        window: &mut Window,
        cx: &mut App,
        edit: impl FnOnce(&mut crate::settings::extension_bar::ExtensionBar),
    ) {
        let Some(root) = self
            .active()
            .filter(|active| active.id == workspace)
            .and_then(|active| active.root.to_str())
        else {
            return;
        };
        let mut panel = self.effective_bar(cx);
        edit(&mut panel);
        settings::edit_project_bar(window, cx, root.to_owned(), panel);
    }

    fn bar_item(
        &self,
        item: ExtensionItem,
        anchor: Anchor,
        compact: bool,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let workspace = self.active()?.id;
        let (status, active) = self.item_status(item, cx)?;
        let preference = self.effective_bar(cx).item(item);
        let display = if compact {
            ItemDisplay::Badge
        } else {
            preference.display
        };
        let icon = match item {
            ExtensionItem::Editor => IconName::FileCode,
            ExtensionItem::Git => IconName::GitBranch,
        };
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
        let opened = match item {
            ExtensionItem::Editor => button
                .on_click(cx.listener(move |view, _, window, cx| {
                    if view.active().is_some_and(|active| active.id == workspace) {
                        view.perform(Builtin::OpenEditor, window, cx);
                    }
                }))
                .into_any_element(),
            ExtensionItem::Git => {
                let owner = cx.weak_entity();
                self.extension_popover(PopoverTrigger::Git, workspace, anchor, button, cx)
                    .content(move |_, _, cx| {
                        Self::git_popover_body(workspace, &status.detail, &owner, cx)
                    })
                    .into_any_element()
            }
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
        workspace: WorkspaceId,
        anchor: Anchor,
        button: Button,
        cx: &Context<Self>,
    ) -> Popover {
        let owner = cx.weak_entity();
        let current = (workspace, trigger);
        Popover::new(match trigger {
            PopoverTrigger::Git => "git-bar-popover",
            PopoverTrigger::PinnedOverflow => "pinned-tools-popover",
        })
        .anchor(anchor)
        .arrow(true)
        .open(self.bar.popover == Some(current))
        .on_open_change(move |open, _, cx| {
            let _ = owner.update(cx, |view, cx| {
                if *open || view.bar.popover == Some(current) {
                    view.bar.popover = open.then_some(current);
                    view.bar.overflow_git = false;
                    cx.notify();
                }
            });
        })
        .trigger(button)
    }

    fn git_popover_body(
        workspace: WorkspaceId,
        detail: &str,
        owner: &WeakEntity<Self>,
        cx: &Context<PopoverState>,
    ) -> impl IntoElement + use<> {
        let owner = owner.clone();
        div()
            .id("git-bar-status")
            .test_support()
            .role(Role::Group)
            .aria_label("Git status")
            .w(px(236.))
            .flex()
            .flex_col()
            .gap_2()
            .child(div().text_sm().child(if detail.is_empty() {
                "Git status unavailable".into()
            } else {
                detail.to_owned()
            }))
            .child(
                Button::new("open-git-from-bar")
                    .outline()
                    .small()
                    .label("Open Git")
                    .on_click(cx.listener(move |state, _, window, cx| {
                        state.dismiss(window, cx);
                        let _ = owner.update(cx, |host, cx| {
                            if host.active().is_some_and(|active| active.id == workspace) {
                                host.show_git(workspace, window, cx);
                            }
                        });
                    })),
            )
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
        let workspace = self.active()?.id;
        let showing_git = self.bar.overflow_git && items.contains(&ExtensionItem::Git);
        let detail = self
            .item_status(ExtensionItem::Git, cx)
            .map_or_else(String::new, |(status, _)| status.detail);
        let trigger = Button::new("pinned-extension-overflow")
            .small()
            .ghost()
            .icon(IconName::Ellipsis)
            .accessibility_label("Pinned extensions");
        Some(
            group.child(
                self.extension_popover(
                    PopoverTrigger::PinnedOverflow,
                    workspace,
                    Anchor::TopRight,
                    trigger,
                    cx,
                )
                .content(move |_, _, cx| {
                    if showing_git {
                        return Self::git_popover_body(workspace, &detail, &owner, cx)
                            .into_any_element();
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
                                    if item == ExtensionItem::Editor {
                                        state.dismiss(window, cx);
                                    }
                                    let _ = owner.update(cx, |view, cx| {
                                        if view
                                            .active()
                                            .is_some_and(|active| active.id == workspace)
                                        {
                                            match item {
                                                ExtensionItem::Editor => {
                                                    view.perform(Builtin::OpenEditor, window, cx)
                                                }
                                                ExtensionItem::Git => {
                                                    view.bar.overflow_git = true;
                                                    cx.notify();
                                                }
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
