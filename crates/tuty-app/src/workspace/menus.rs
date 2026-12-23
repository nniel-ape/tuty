//! Context menus capture the clicked row or pane without activating it.
use super::{Builtin, OpenPalette, Origin, WorkspaceView};
use crate::{settings, terminal::TerminalView};
use gpui_kit::{
    assets::IconName,
    component::menu::{PopupMenu, PopupMenuItem as Item},
    prelude::FluentBuilder,
    *,
};
use tuty_protocol::{ActivityUpdate, Request};

#[derive(Clone, Copy)]
pub(super) enum MenuFor {
    Workspace,
    Tab,
    Pane,
    New,
    Window,
}

pub(super) struct OpenMenu {
    pub target: Origin,
    kind: MenuFor,
    popup: WeakEntity<PopupMenu>,
}

impl WorkspaceView {
    pub(super) fn menu_row(&self) -> Option<Origin> {
        self.menu.as_ref().and_then(|menu| {
            matches!(menu.kind, MenuFor::Workspace | MenuFor::Tab).then_some(menu.target)
        })
    }

    fn track_menu(
        &mut self,
        kind: MenuFor,
        target: Origin,
        popup: Entity<PopupMenu>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.pending_fold = None;
        let id = popup.entity_id();
        self.menu = Some(OpenMenu {
            kind,
            target,
            popup: popup.downgrade(),
        });
        cx.subscribe(&popup, move |view, _, _: &DismissEvent, cx| {
            view.forget_menu(id, cx);
        })
        .detach();
        // Removing the trigger (a closing tab, for example) drops the menu
        // without dispatching DismissEvent.
        cx.observe_release_in(&popup, window, move |view, _, window, cx| {
            if view.forget_menu(id, cx)
                && view.rename.is_none()
                && view.palette.is_none()
                && !settings::is_open(window, cx)
            {
                view.restore_focus(window, cx);
            }
        })
        .detach();
        cx.notify();
    }

    fn forget_menu(&mut self, id: EntityId, cx: &mut Context<Self>) -> bool {
        if self
            .menu
            .as_ref()
            .is_some_and(|menu| menu.popup.entity_id() == id)
        {
            self.menu = None;
            cx.notify();
            return true;
        }
        false
    }

    pub(super) fn dismiss_menu(&mut self, cx: &mut Context<Self>) {
        if let Some(menu) = self.menu.take() {
            let _ = menu.popup.update(cx, |_, cx| cx.emit(DismissEvent));
            cx.notify();
        }
    }

    pub(super) fn menu_for(
        &self,
        kind: MenuFor,
        target: Origin,
        cx: &Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + use<> {
        let owner = cx.weak_entity();
        move |menu, window, cx| {
            let Some(view) = owner.upgrade() else {
                return menu;
            };
            let menu = crate::fit_menu(menu, window);
            if !view.read(cx).is_live(target) {
                return menu;
            }
            let popup = cx.entity();
            view.update(cx, |view, cx| {
                view.track_menu(kind, target, popup, window, cx)
            });
            let view = view.read(cx);
            let item = |command: Builtin, label: &'static str| {
                let owner = owner.clone();
                Item::new(label)
                    .icon(command.icon())
                    .disabled(!view.available_at(command, target, cx))
                    .when(target == view.origin(), |item| {
                        item.action(command.action())
                    })
                    .on_click(move |_, w, cx| {
                        let _ =
                            owner.update(cx, |view, cx| view.perform_at(command, target, w, cx));
                    })
            };
            let workspace = view.workspace_at(target);
            let tab = view.tab_at(target);
            let surface = target
                .surface
                .and_then(|id| view.layout.as_ref()?.surface(id));
            let directory = surface
                .map(|s| &s.directory)
                .or_else(|| workspace.map(|w| &w.root));
            let location = |menu: PopupMenu| {
                let Some(path) = directory.cloned() else {
                    return menu;
                };
                let copy = path.display().to_string();
                menu.item(Item::new("Copy Path").icon(IconName::Clipboard).on_click(
                    move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                    },
                ))
                .item(
                    Item::new("Reveal in Finder")
                        .icon(IconName::FolderOpen)
                        .on_click(move |_, _, cx| {
                            cx.reveal_path(&path);
                        }),
                )
            };
            let copy_name = |name: String| {
                Item::new("Copy Name")
                    .icon(IconName::Copy)
                    .on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(name.clone()));
                    })
            };
            let new_tab = || item(Builtin::NewTab, "New Terminal Tab");
            let split = || item(Builtin::SplitRight, "Split Right");
            let balance = || item(Builtin::BalanceSplit, "Balance Panes");
            match kind {
                MenuFor::New => menu
                    .item(new_tab())
                    .when(view.available_at(Builtin::SplitRight, target, cx), |menu| {
                        menu.item(split())
                    }),
                MenuFor::Window => menu
                    .item(item(Builtin::OpenProject, "Open Workspace…"))
                    .item(new_tab())
                    .separator()
                    .item(item(
                        Builtin::ToggleSidebar,
                        if view.sidebar_hidden {
                            "Show Sidebar"
                        } else {
                            "Hide Sidebar"
                        },
                    ))
                    .item(
                        Item::new("Command Palette")
                            .icon(IconName::Command)
                            .action(Box::new(OpenPalette)),
                    )
                    .item(item(Builtin::Settings, "Settings…")),
                MenuFor::Workspace => {
                    let Some(workspace) = workspace else {
                        return menu;
                    };
                    let id = workspace.id;
                    let expanded = view.workspace_expanded(workspace);
                    let owner = owner.clone();
                    let fold = Item::new(if expanded {
                        "Collapse Workspace"
                    } else {
                        "Expand Workspace"
                    })
                    .icon(if expanded {
                        IconName::ChevronUp
                    } else {
                        IconName::ChevronDown
                    })
                    .on_click(move |_, _, cx| {
                        let _ = owner.update(cx, |v, cx| v.set_expanded(id, !expanded, cx));
                    });
                    let menu = menu
                        .item(new_tab())
                        .separator()
                        .item(item(Builtin::RenameWorkspace, "Rename Workspace…"))
                        .item(copy_name(workspace.name.clone()));
                    location(menu)
                        .separator()
                        .item(fold)
                        .item(item(Builtin::CloseProject, "Close Empty Workspace"))
                }
                MenuFor::Tab => {
                    let Some(tab) = tab else { return menu };
                    let menu = menu
                        .item(item(Builtin::RenameTab, "Rename Tab…"))
                        .item(item(Builtin::DuplicateSession, "Duplicate Session"))
                        .when(!tab.automatic_title, |menu| {
                            menu.item(item(Builtin::UseTerminalTitle, "Use Terminal Title"))
                        })
                        .item(copy_name(view.tab_title(tab, cx)));
                    let menu = location(menu)
                        .separator()
                        .when(tab.right.is_none(), |menu| menu.item(split()))
                        .when(tab.right.is_some(), |menu| menu.item(balance()));
                    let mut menu = menu;
                    for surface in tab.surfaces() {
                        let Some(layout) = &view.layout else { continue };
                        let Some(id) = layout.surface(surface).and_then(|s| s.session) else {
                            continue;
                        };
                        if layout
                            .activity
                            .get(&id)
                            .is_some_and(|a| a.notification.is_some())
                        {
                            let owner = owner.clone();
                            let label = if tab.right.is_none() {
                                "Dismiss Notification"
                            } else if surface == tab.left {
                                "Dismiss Left Notification"
                            } else {
                                "Dismiss Right Notification"
                            };
                            menu = menu.item(Item::new(label).icon(IconName::BellOff).on_click(
                                move |_, _, cx| {
                                    let _ = owner.update(cx, |view, cx| {
                                        view.request(
                                            Request::Activity {
                                                id,
                                                update: ActivityUpdate::Notification { text: None },
                                            },
                                            cx,
                                        )
                                    });
                                },
                            ));
                        }
                    }
                    menu.separator().item(item(Builtin::CloseTab, "Close Tab"))
                }
                MenuFor::Pane => {
                    let Some(pane) = target.surface.and_then(|id| view.panes.get(&id)) else {
                        return menu;
                    };
                    let menu = TerminalView::edit_menu(menu, &pane.view, cx).separator();
                    let mut menu = if let Some(tab) = tab.filter(|t| t.right.is_some()) {
                        let label = if tab.focus == tab.left {
                            "Switch to Right Pane"
                        } else {
                            "Switch to Left Pane"
                        };
                        menu.item(item(Builtin::NextPane, label)).item(balance())
                    } else {
                        menu.item(split())
                    };
                    for (cmd, label) in [
                        (Builtin::MoveToTab, "Move Terminal to New Tab"),
                        (Builtin::MoveLeft, "Move Terminal to Left Pane"),
                        (Builtin::MoveRight, "Move Terminal to Right Pane"),
                    ] {
                        if view.available_at(cmd, target, cx) {
                            menu = menu.item(item(cmd, label));
                        }
                    }
                    menu.separator()
                        .when(
                            view.available_at(Builtin::RestartShell, target, cx),
                            |menu| menu.item(item(Builtin::RestartShell, "Restart Shell")),
                        )
                        .item(if view.available_at(Builtin::ClosePane, target, cx) {
                            item(Builtin::ClosePane, "Close Pane")
                        } else {
                            item(Builtin::CloseTab, "Close Tab")
                        })
                        .when(view.available_at(Builtin::Terminate, target, cx), |menu| {
                            menu.item(item(Builtin::Terminate, "Terminate Session…").danger())
                        })
                }
            }
        }
    }
}
