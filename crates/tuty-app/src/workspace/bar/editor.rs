//! Interactive editing of the current window's effective Extension Bar layout.
use super::{
    BarDrag, BarPosition, DragLabel, ExtensionItem, ItemLocation, Slot, Space, WorkspaceView,
    settings,
};
use crate::settings::extension_bar::{BarDensity, ExtensionBar, ItemVisibility, POSITIONS};
use gpui_kit::{assets::IconName, base::Selectable, prelude::FluentBuilder};
use gpui_kit::{
    component::{
        ActiveTheme, Icon, Sizable,
        button::{Button, ButtonVariants},
        menu::{DropdownMenu, PopupMenu, PopupMenuItem},
    },
    *,
};
use tuty_protocol::WorkspaceId;

impl WorkspaceView {
    pub(in crate::workspace) fn bar_is_editing(&self) -> bool {
        self.bar_is_editing_for(self.active().map(|workspace| workspace.id))
    }

    pub(in crate::workspace) fn bar_is_editing_for(&self, workspace: Option<WorkspaceId>) -> bool {
        self.bar
            .editing
            .as_ref()
            .is_some_and(|e| e.workspace == workspace)
    }

    pub(crate) fn start_bar_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel_bar_drag(window, cx);
        self.bar.properties = None;
        self.bar.popover = None;
        self.bar.overflow_item = None;
        let focus = cx.focus_handle().tab_stop(true);
        focus.focus(window, cx);
        self.bar.editing = Some(super::Editing {
            workspace: self.active().map(|w| w.id),
            project: false,
            focus,
        });
        cx.notify();
    }

    pub(in crate::workspace) fn finish_bar_edit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cancel_bar_drag(window, cx);
        self.bar.editing = None;
        self.bar.properties = None;
        self.bar.popover = None;
        self.bar.overflow_item = None;
        self.restore_focus(window, cx);
        cx.notify();
    }

    pub(in crate::workspace) fn bar_edit_key(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.cancel_bar_drag(window, cx) {
            return true;
        }
        if self.bar_is_editing()
            && self.bar.properties.is_none()
            && self.bar.popover.is_none()
            && self.palette.is_none()
            && self.switcher.is_none()
            && self.rename.is_none()
            && self.menu.is_none()
            && !settings::is_open(window, cx)
        {
            self.finish_bar_edit(window, cx);
            return true;
        }
        false
    }

    pub(super) fn edit_bar_menu_item(owner: WeakEntity<Self>) -> PopupMenuItem {
        PopupMenuItem::new("Customize Extension Bar…").on_click(move |_, window, cx| {
            let _ = owner.update(cx, |view, cx| view.start_bar_edit(window, cx));
        })
    }

    pub(super) fn edit_bar_at(
        &self,
        workspace: Option<WorkspaceId>,
        window: &mut Window,
        cx: &mut App,
        edit: impl FnOnce(&mut ExtensionBar),
    ) {
        let active = self.active();
        if active.map(|active| active.id) != workspace {
            return;
        }
        let local =
            self.project_bar_edit() || (!self.bar_is_editing() && self.has_bar_override(cx));
        let mut panel = if local {
            self.effective_bar(cx)
        } else {
            settings::current(cx).extension_bar.clone()
        };
        let previous = panel.clone();
        edit(&mut panel);
        if panel == previous {
            return;
        }
        if !local {
            settings::edit_global_bar(window, cx, panel);
        } else if let Some(root) = active.and_then(|a| a.root.to_str()) {
            if panel.position != previous.position {
                settings::set_project_bar_position(window, cx, root.into(), panel.position);
            } else {
                settings::edit_project_bar(window, cx, root.into(), panel);
            }
        }
    }

    pub(in crate::workspace) fn project_bar_edit(&self) -> bool {
        self.bar_is_editing() && self.bar.editing.as_ref().is_some_and(|e| e.project)
    }

    fn has_bar_override(&self, cx: &App) -> bool {
        self.active()
            .and_then(|a| a.root.to_str())
            .and_then(|r| settings::current(cx).projects.overrides.get(r))
            .is_some_and(|p| p.panel.is_some())
    }

    pub(super) fn move_slot(
        &self,
        slot: Slot,
        location: ItemLocation,
        before: Option<Slot>,
        window: &mut Window,
        cx: &mut App,
    ) {
        if !self.bar_is_editing() {
            return;
        }
        let workspace = self.active().map(|w| w.id);
        if let Slot::Item(item) = slot
            && !self.bar_item_enabled(item, cx)
        {
            return;
        }
        let order = self.edit_slots(&self.effective_bar(cx), location, cx);
        self.edit_bar_at(workspace, window, cx, |bar| {
            if location != ItemLocation::Hidden
                && order
                    .iter()
                    .position(|s| *s == slot)
                    .is_some_and(|n| order.get(n + 1).copied() == before)
            {
                return;
            }
            bar.place(slot, location, before);
            if let Slot::Item(i) = slot
                && location != ItemLocation::Hidden
                && bar.item(i).visibility == ItemVisibility::Hidden
            {
                bar.item_mut(i).visibility = ItemVisibility::Always;
            }
        });
    }

    fn edit_slots(&self, bar: &ExtensionBar, loc: ItemLocation, cx: &App) -> Vec<Slot> {
        let mut slots = if loc == ItemLocation::TitleBar {
            bar.items(loc).map(Slot::Item).collect()
        } else {
            bar.strip()
        };
        slots.retain(|s| match s {
            Slot::Item(i) => self.bar_item_enabled(*i, cx),
            _ => true,
        });
        slots
    }

    // Open on click release so a drag can start on the same button.
    pub(super) fn property_button(
        &self,
        button: Button,
        item: ExtensionItem,
        cx: &Context<Self>,
    ) -> Button {
        let workspace = self.active().map(|w| w.id);
        let owner = cx.weak_entity();
        button.on_click(move |_, w, cx| {
            let pos = w.mouse_position();
            let popup = PopupMenu::build(w, cx, |m, w, cx| {
                Self::arrange_item_menu(m, item, workspace, &owner, w, cx)
            });
            let _ = owner.update(cx, |v, cx| {
                if !v.bar_is_editing_for(workspace) {
                    return;
                }
                cx.subscribe(&popup, |v, menu, _: &DismissEvent, cx| {
                    if v.bar.properties.as_ref().is_some_and(|(_, p)| p == &menu) {
                        v.bar.properties = None;
                        cx.notify();
                    }
                })
                .detach();
                popup.focus_handle(cx).focus(w, cx);
                v.bar.properties = Some((pos, popup));
                cx.notify();
            });
        })
    }

    pub(super) fn movable(
        &self,
        element: Stateful<Div>,
        item: Slot,
        from_palette: bool,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let workspace = self.active().map(|w| w.id);
        let owner = cx.weak_entity();
        element.cursor_grab().on_drag(
            BarDrag {
                workspace,
                item,
                from_palette,
            },
            move |drag, _, _, cx| {
                let _ = owner.update(cx, |v, cx| {
                    v.bar.dragging = Some(*drag);
                    cx.notify();
                });
                cx.new(|_| DragLabel(drag.item.label()))
            },
        )
    }

    fn palette_tile(&self, slot: Slot, width: Pixels, compact: bool, cx: &Context<Self>) -> Div {
        let theme = cx.theme();
        let (id, detail, action) = match slot {
            Slot::Item(item) => {
                let pref = self.effective_bar(cx).item(item);
                let state = match (pref.location, pref.visibility) {
                    (ItemLocation::Hidden, _) | (_, ItemVisibility::Hidden) => "Hidden",
                    (ItemLocation::TitleBar, _) => "In title bar",
                    _ => "On bar",
                };
                (
                    format!("palette-{}", item.key()),
                    state,
                    self.property_button(
                        Button::new(format!("properties-{}", item.key()))
                            .icon(IconName::Ellipsis)
                            .accessibility_label(format!("{} options", item.label()))
                            .tooltip(format!("{} options", item.label())),
                        item,
                        cx,
                    ),
                )
            }
            Slot::Space { kind, .. } => {
                let detail = match kind {
                    Space::Fixed => "16 px gap",
                    Space::Flexible => "Fills free space",
                    Space::Separator => "Thin line",
                };
                (
                    format!("palette-{kind:?}"),
                    detail,
                    Button::new(format!("add-{kind:?}"))
                        .icon(IconName::Plus)
                        .accessibility_label(format!("Add {}", kind.label()))
                        .tooltip("Add at end of bar")
                        .on_click(cx.listener(move |v, _, w, cx| {
                            v.move_slot(slot, ItemLocation::Leading, None, w, cx)
                        })),
                )
            }
        };
        let grip = div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .children((0..3).map(|_| {
                div().flex().gap(px(2.)).children(
                    (0..2).map(|_| div().size(px(2.)).rounded_full().bg(theme.muted_foreground)),
                )
            }));
        let drag = self
            .movable(div().id(id), slot, true, cx)
            .test_support()
            .role(Role::Group)
            .aria_label(slot.label())
            .flex()
            .items_center()
            .gap_2()
            .pl_2()
            .pr_1()
            .h_full()
            .min_w_0()
            .flex_1()
            .rounded_md()
            .hover(|d| d.bg(theme.list_hover))
            .child(grip)
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .gap_1()
                            .items_center()
                            .when_some(
                                match slot {
                                    Slot::Item(i) => Some(i.icon()),
                                    _ => None,
                                },
                                |d, icon| d.child(Icon::new(icon).small()),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(slot.label()),
                            ),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(detail),
                    ),
            );
        div()
            .flex()
            .items_center()
            .w(width)
            .h(if compact { px(44.) } else { px(52.) })
            .pr_1()
            .bg(theme.sidebar)
            .border_1()
            .border_color(theme.border)
            .rounded_md()
            .child(drag)
            .child(action.small().outline())
    }

    fn compact_bar_choice<T: Copy + PartialEq + 'static, const N: usize>(
        &self,
        label: &'static str,
        choices: [(T, &'static str); N],
        value: T,
        change: fn(&mut ExtensionBar, T),
        cx: &Context<Self>,
    ) -> Div {
        let owner = cx.weak_entity();
        let workspace = self.active().map(|w| w.id);
        let selected = choices
            .iter()
            .find(|(v, _)| *v == value)
            .map_or("", |(_, title)| *title);
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(label),
            )
            .child(
                Button::new(format!("bar-choice-{label}"))
                    .small()
                    .outline()
                    .label(selected)
                    .icon(IconName::ChevronDown)
                    .dropdown_menu(move |mut menu, _, _| {
                        for (choice, title) in choices {
                            let owner = owner.clone();
                            menu = menu.item(
                                PopupMenuItem::new(title).checked(choice == value).on_click(
                                    move |_, w, cx| {
                                        let _ = owner.update(cx, |v, cx| {
                                            if v.bar_is_editing_for(workspace) {
                                                v.edit_bar_at(workspace, w, cx, |bar| {
                                                    change(bar, choice)
                                                })
                                            }
                                        });
                                    },
                                ),
                            );
                        }
                        menu
                    }),
            )
    }

    pub(in crate::workspace) fn bar_editor(
        &self,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<impl IntoElement> {
        if !self.bar_is_editing() {
            return None;
        }
        let bar = self.effective_bar(cx);
        let workspace = self.active().map(|w| w.id);
        let local = self.project_bar_edit();
        let size = window.viewport_size();
        let vertical = matches!(bar.position, BarPosition::Left | BarPosition::Right);
        let width =
            (size.width - if vertical { px(96.) } else { px(16.) }).clamp(px(180.), px(548.));
        let compact = width < px(404.);
        let padding = if compact { px(9.) } else { px(16.) };
        let theme = cx.theme();
        let body_width = width - padding * 2. - px(2.);
        let cols = ((body_width + px(8.)) / px(156.)).floor().clamp(1., 3.);
        let tile_width = (body_width + px(8.)) / cols - px(8.);
        let removing = self.bar.dragging.is_some_and(|d| !d.from_palette);
        let segment = |id: String, label: &'static str, selected: bool| {
            Button::new(id)
                .small()
                .ghost()
                .label(label)
                .selected(selected)
                .aria_selected(selected)
                .when(selected, |b| b.text_color(theme.primary))
        };
        let owner = cx.weak_entity();
        let row = || {
            div()
                .flex_shrink_0()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_1()
        };
        let setting = |label: &'static str, options: Div| {
            row()
                .gap_2()
                .child(
                    div()
                        .w(px(76.))
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(label),
                )
                .child(
                    options
                        .bg(theme.sidebar)
                        .border_1()
                        .border_color(theme.border)
                        .rounded_md()
                        .p(px(2.)),
                )
        };
        let scope = row().children(
            [(false, "All Workspaces"), (true, "This Project")]
                .into_iter()
                .filter(|(p, _)| !*p || workspace.is_some())
                .map(|(project, label)| {
                    segment(format!("bar-scope-{project}"), label, project == local).on_click(
                        cx.listener(move |v, _, w, cx| {
                            v.cancel_bar_drag(w, cx);
                            if let Some(edit) = &mut v.bar.editing {
                                edit.project = project;
                            }
                            cx.notify();
                        }),
                    )
                }),
        );
        let tiles = row().gap(px(8.)).children(
            ExtensionItem::all()
                .filter(|&i| self.bar_item_enabled(i, cx))
                .map(Slot::Item)
                .chain(
                    [Space::Fixed, Space::Flexible, Space::Separator]
                        .map(|kind| bar.new_space(kind)),
                )
                .map(|slot| self.palette_tile(slot, tile_width, compact, cx)),
        );
        let controls = row().children(POSITIONS.map(|(position, label)| {
            segment(
                format!("extension-bar-position-{label}"),
                label,
                bar.position == position,
            )
            .on_click(cx.listener(move |v, _, w, cx| {
                v.edit_bar_at(workspace, w, cx, |b| b.position = position)
            }))
        }));
        let densities = [
            (BarDensity::Compact, "Compact"),
            (BarDensity::Comfortable, "Comfortable"),
        ];
        let density = row().children(densities.map(|(d, label)| {
            segment(
                format!("extension-bar-density-{label}"),
                label,
                bar.density == d,
            )
            .on_click(
                cx.listener(move |v, _, w, cx| v.edit_bar_at(workspace, w, cx, |b| b.density = d)),
            )
        }));
        Some(
            div()
                .absolute()
                .left((size.width - width) / 2.)
                .top(
                    ((size.height - px(396.)) / 2.).max(if bar.position == BarPosition::Top {
                        px(68.)
                    } else {
                        px(40.)
                    }),
                )
                .w(width)
                .occlude()
                .id("bar-customizer")
                .tab_group()
                .on_key_down(|e, w, cx| {
                    if e.keystroke.key == "tab" {
                        if e.keystroke.modifiers.shift {
                            w.focus_prev(cx);
                        } else {
                            w.focus_next(cx);
                        }
                        cx.stop_propagation();
                    }
                })
                .max_h(
                    (size.height
                        - if bar.position == BarPosition::Top {
                            px(82.)
                        } else {
                            px(80.)
                        })
                    .max(px(80.)),
                )
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(if compact { px(5.) } else { px(12.) })
                .p(padding)
                .bg(cx.theme().popover)
                .border_1()
                .border_color(if removing {
                    theme.primary
                } else {
                    theme.border
                })
                .rounded_lg()
                .shadow_md()
                .on_drop(move |drag: &BarDrag, w, cx| {
                    let _ = owner.update(cx, |v, cx| {
                        if v.bar.dragging.take() == Some(*drag)
                            && workspace == drag.workspace
                            && !drag.from_palette
                        {
                            v.move_slot(drag.item, ItemLocation::Hidden, None, w, cx);
                            cx.notify();
                        }
                    });
                })
                .child(
                    row()
                        .justify_between()
                        .child(div().font_weight(FontWeight::SEMIBOLD).child(if compact {
                            "Extension Bar"
                        } else {
                            "Customize Extension Bar"
                        }))
                        .child(
                            Button::new("finish-extension-bar-edit")
                                .track_focus(&self.bar.editing.as_ref()?.focus)
                                .primary()
                                .small()
                                .label("Done")
                                .on_click(cx.listener(|v, _, w, cx| v.finish_bar_edit(w, cx))),
                        ),
                )
                .children(self.bar.properties.as_ref().map(|(pos, menu)| {
                    deferred(
                        anchored()
                            .position(*pos)
                            .snap_to_window_with_margin(px(8.))
                            .child(menu.clone()),
                    )
                    .with_priority(2)
                }))
                .child(
                    (if compact {
                        scope
                            .max_w(body_width)
                            .bg(theme.sidebar)
                            .rounded_md()
                            .p(px(2.))
                    } else {
                        setting("Edit", scope)
                    })
                    .children((!local && self.has_bar_override(cx)).then(
                        || {
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("Project uses its own layout")
                        },
                    )),
                )
                .when(compact, |d| {
                    d.child(
                        row()
                            .gap_3()
                            .child(self.compact_bar_choice(
                                "Position",
                                POSITIONS,
                                bar.position,
                                |bar, v| bar.position = v,
                                cx,
                            ))
                            .child(self.compact_bar_choice(
                                "Density",
                                densities,
                                bar.density,
                                |bar, v| bar.density = v,
                                cx,
                            )),
                    )
                })
                .when(!compact, |d| {
                    d.child(setting("Position", controls))
                        .child(setting("Density", density))
                })
                .child(
                    div()
                        .border_t_1()
                        .border_color(theme.border)
                        .pt(if compact { px(4.) } else { px(8.) })
                        .flex_shrink_0()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .child(match bar.position {
                            BarPosition::Bottom => "Drag items to the bottom bar",
                            BarPosition::Top => "Drag items to the top bar",
                            BarPosition::Left => "Drag items to the left bar",
                            BarPosition::Right => "Drag items to the right bar",
                            BarPosition::Hidden => "Choose a position to show the bar",
                        }),
                )
                .child(tiles)
                .child(
                    row()
                        .justify_between()
                        .border_t_1()
                        .border_color(theme.border)
                        .pt_2()
                        .child(
                            div()
                                .text_xs()
                                .text_color(if removing {
                                    theme.primary
                                } else {
                                    theme.muted_foreground
                                })
                                .child(if removing {
                                    "Drop here to remove"
                                } else if compact {
                                    "Drag back to remove"
                                } else {
                                    "Drag items back here to remove"
                                }),
                        )
                        .child(
                            Button::new("reset-extension-bar")
                                .small()
                                .outline()
                                .label(if local {
                                    "Use Global Layout"
                                } else {
                                    "Restore Defaults"
                                })
                                .on_click(cx.listener(move |v, _, w, cx| {
                                    let root = if local {
                                        let Some(r) = v.active().and_then(|a| a.root.to_str())
                                        else {
                                            return;
                                        };
                                        Some(r.to_owned())
                                    } else {
                                        None
                                    };
                                    settings::reset_bar(w, cx, root);
                                    if let Some(edit) = &mut v.bar.editing {
                                        edit.project = false;
                                    }
                                    cx.notify();
                                })),
                        ),
                ),
        )
    }

    pub(super) fn arrange_item_menu(
        mut menu: PopupMenu,
        item: ExtensionItem,
        workspace: Option<WorkspaceId>,
        owner: &WeakEntity<Self>,
        window: &mut Window,
        cx: &mut Context<PopupMenu>,
    ) -> PopupMenu {
        let Some(view) = owner.upgrade() else {
            return menu;
        };
        let view = view.read(cx);
        let bar = view.effective_bar(cx);
        let preference = bar.item(item);
        if view.bar_is_editing() {
            let location = if preference.location == ItemLocation::Trailing {
                ItemLocation::Leading
            } else {
                preference.location
            };
            let order = view.edit_slots(&bar, location, cx);
            if let Some(index) = order.iter().position(|s| *s == Slot::Item(item)) {
                for (title, before, enabled) in [
                    (
                        "Move Earlier",
                        index.checked_sub(1).map(|i| order[i]),
                        index > 0,
                    ),
                    (
                        "Move Later",
                        order.get(index + 2).copied(),
                        index + 1 < order.len(),
                    ),
                ] {
                    menu = menu.item(
                        Self::bar_menu_change(owner, workspace, item, title, false, move |b| {
                            b.place(Slot::Item(item), location, before)
                        })
                        .disabled(!enabled),
                    );
                }
            }
            for (loc, title) in [
                (ItemLocation::Leading, "Move to Bar"),
                (ItemLocation::TitleBar, "Move to Title Bar"),
            ] {
                if loc != location {
                    menu = menu.item(Self::bar_menu_change(
                        owner,
                        workspace,
                        item,
                        title,
                        false,
                        move |b| {
                            b.place(Slot::Item(item), loc, None);
                            if b.item(item).visibility == ItemVisibility::Hidden {
                                b.item_mut(item).visibility = ItemVisibility::Always;
                            }
                        },
                    ));
                }
            }
        }
        if preference.location != ItemLocation::Hidden {
            menu = menu.item(Self::bar_menu_change(
                owner,
                workspace,
                item,
                "Hide from Bar",
                false,
                move |b| b.item_mut(item).location = ItemLocation::Hidden,
            ));
        }
        if !view.bar_is_editing() {
            menu = menu.item(Self::edit_bar_menu_item(owner.clone()));
        }
        let display_owner = owner.clone();
        let visibility_owner = owner.clone();
        menu.submenu("Display", window, cx, move |menu, _, _| {
            item.displays()
                .into_iter()
                .fold(menu, |menu, (display, label)| {
                    menu.item(Self::bar_menu_change(
                        &display_owner,
                        workspace,
                        item,
                        label,
                        display == preference.display,
                        move |bar| bar.item_mut(item).display = display,
                    ))
                })
        })
        .submenu("Visibility", window, cx, move |menu, _, _| {
            item.visibilities(preference.display)
                .into_iter()
                .filter(|(v, _)| *v != ItemVisibility::Hidden)
                .fold(menu, |menu, (visibility, label)| {
                    menu.item(Self::bar_menu_change(
                        &visibility_owner,
                        workspace,
                        item,
                        label,
                        visibility == preference.visibility,
                        move |bar| bar.item_mut(item).visibility = visibility,
                    ))
                })
        })
    }

    fn bar_menu_change(
        owner: &WeakEntity<Self>,
        workspace: Option<WorkspaceId>,
        item: ExtensionItem,
        label: impl Into<SharedString>,
        checked: bool,
        change: impl Fn(&mut ExtensionBar) + 'static,
    ) -> PopupMenuItem {
        let owner = owner.clone();
        PopupMenuItem::new(label)
            .checked(checked)
            .on_click(move |_, window, cx| {
                let _ = owner.update(cx, |view, cx| {
                    if view.bar_item_enabled(item, cx) {
                        view.edit_bar_at(workspace, window, cx, &change);
                    }
                });
            })
    }
}
