//! Interactive editing of the current window's effective Extension Bar layout.
use super::{ExtensionItem, ItemLocation, LOCATIONS, WorkspaceView, settings};
use crate::settings::extension_bar::ExtensionBar;
use gpui_kit::{
    component::{
        ActiveTheme, Sizable,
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
        self.bar.editing == Some(workspace)
    }

    pub(in crate::workspace) fn start_bar_edit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.bar.popover = None;
        self.bar.overflow_item = None;
        self.bar.editing = Some(self.active().map(|workspace| workspace.id));
        self.restore_focus(window, cx);
        cx.notify();
    }

    pub(in crate::workspace) fn finish_bar_edit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cancel_bar_drag(window, cx);
        self.bar.editing = None;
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
        PopupMenuItem::new("Edit Extension Bar…").on_click(move |_, window, cx| {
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
        let mut panel = self.effective_bar(cx);
        let previous = panel.clone();
        edit(&mut panel);
        if panel == previous {
            return;
        }
        if let Some(root) = active.and_then(|active| active.root.to_str()) {
            settings::edit_project_bar(window, cx, root.to_owned(), panel);
        } else if workspace.is_none() {
            settings::edit_global_bar(window, cx, panel);
        }
    }

    pub(in crate::workspace) const BAR_EDITOR_HEIGHT: f32 = 30.;

    pub(in crate::workspace) fn bar_editor(&self, cx: &Context<Self>) -> Option<Div> {
        if !self.bar_is_editing() {
            return None;
        }
        let workspace = self.active().map(|workspace| workspace.id);
        let scope = self.active().map_or_else(
            || "Application".to_owned(),
            |workspace| self.effective_workspace_name(workspace).to_owned(),
        );
        let owner = cx.weak_entity();
        let items: Vec<_> = ExtensionItem::all()
            .filter(|&item| self.bar_item_enabled(item, cx))
            .collect();
        Some(
            div()
                .h(px(Self::BAR_EDITOR_HEIGHT))
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .bg(cx.theme().sidebar)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(format!("Editing Extension Bar · {scope}")),
                )
                .child(
                    Button::new("edit-extension-items")
                        .small()
                        .ghost()
                        .label("Items")
                        .dropdown_menu(move |mut menu, window, cx| {
                            for &item in &items {
                                let owner = owner.clone();
                                menu = menu.submenu(
                                    item.label(),
                                    window,
                                    cx,
                                    move |menu, window, cx| {
                                        Self::arrange_item_menu(
                                            menu, item, workspace, &owner, window, cx,
                                        )
                                    },
                                );
                            }
                            let placement_owner = owner.clone();
                            menu.submenu("Bar Position", window, cx, move |mut menu, _, cx| {
                                let position = placement_owner
                                    .upgrade()
                                    .map(|view| view.read(cx).effective_bar(cx).position);
                                for (value, label) in crate::settings::extension_bar::POSITIONS {
                                    let owner = placement_owner.clone();
                                    menu = menu.item(
                                        PopupMenuItem::new(label)
                                            .checked(position == Some(value))
                                            .on_click(move |_, window, cx| {
                                                let _ = owner.update(cx, |view, cx| {
                                                    if view.bar_is_editing()
                                                        && view.active().map(|w| w.id) == workspace
                                                        && view.effective_bar(cx).position != value
                                                    {
                                                        if let Some(root) = view
                                                            .active()
                                                            .and_then(|w| w.root.to_str())
                                                        {
                                                            settings::set_project_bar_position(
                                                                window,
                                                                cx,
                                                                root.to_owned(),
                                                                value,
                                                            );
                                                        } else if workspace.is_none() {
                                                            view.edit_bar_at(
                                                                None,
                                                                window,
                                                                cx,
                                                                |bar| bar.position = value,
                                                            );
                                                        }
                                                    }
                                                });
                                            }),
                                    );
                                }
                                menu
                            })
                        }),
                )
                .child(
                    Button::new("finish-extension-bar-edit")
                        .small()
                        .ghost()
                        .label("Done")
                        .on_click(
                            cx.listener(|view, _, window, cx| view.finish_bar_edit(window, cx)),
                        ),
                ),
        )
    }

    pub(super) fn enabled_bar_items<'a>(
        &'a self,
        bar: &'a ExtensionBar,
        location: ItemLocation,
        cx: &'a App,
    ) -> impl Iterator<Item = ExtensionItem> + 'a {
        bar.items(location)
            .filter(move |&item| self.bar_item_enabled(item, cx))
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
        let order: Vec<_> = view
            .enabled_bar_items(&bar, preference.location, cx)
            .collect();
        if let Some(index) = order.iter().position(|&candidate| candidate == item) {
            for (label, before, enabled) in [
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
                    Self::bar_menu_change(owner, workspace, item, label, false, move |bar| {
                        if enabled {
                            bar.arrange(item, preference.location, before);
                        }
                    })
                    .disabled(!enabled),
                );
            }
        }
        for (location, title) in LOCATIONS {
            menu = menu.item(Self::bar_menu_change(
                owner,
                workspace,
                item,
                format!("Move to {title}"),
                preference.location == location,
                move |bar| {
                    if bar.item(item).location != location {
                        bar.arrange(item, location, None);
                    }
                },
            ));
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
            item.visibilities(preference.display).into_iter().fold(
                menu,
                |menu, (visibility, label)| {
                    menu.item(Self::bar_menu_change(
                        &visibility_owner,
                        workspace,
                        item,
                        label,
                        visibility == preference.visibility,
                        move |bar| bar.item_mut(item).visibility = visibility,
                    ))
                },
            )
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
                    if view.bar_is_editing() && view.bar_item_enabled(item, cx) {
                        view.edit_bar_at(workspace, window, cx, &change);
                    }
                });
            })
    }
}
