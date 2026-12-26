//! An explicit close can stop jobs. The server checks for activity on the
//! original sessions, and validates the same bindings again after consent.
use super::{Builtin, WorkspaceView};
use gpui_kit::{
    component::{
        ActiveTheme, Sizable, WindowExt,
        button::{Button, ButtonVariants},
        dialog::DialogEntrance,
    },
    *,
};
use std::{
    collections::HashMap,
    time::{Duration, SystemTime},
};
use tuty_protocol::{
    CLOSE_GRACE, CloseTarget, Layout, Request, SessionId, SurfaceId, Tab, UndoId, WorkspaceClose,
};

#[derive(Clone)]
pub(crate) enum PendingClose {
    Single(CloseTarget),
    Selected(Vec<CloseTarget>),
    Workspace(WorkspaceClose),
}

impl PendingClose {
    pub(super) fn surfaces(&self) -> impl Iterator<Item = SurfaceId> + '_ {
        let targets = match self {
            Self::Selected(targets) => targets.as_slice(),
            Self::Single(t) => std::slice::from_ref(t),
            Self::Workspace(t) => t.targets.as_slice(),
        };
        targets
            .iter()
            .flat_map(|t| t.bindings.iter().map(|(id, _)| *id))
    }

    pub(super) fn valid(&self, layout: &Layout) -> bool {
        match self {
            Self::Selected(targets) => targets.iter().all(|t| {
                layout.recheck_close(t)
                    && layout
                        .tree
                        .workspace(t.workspace)
                        .is_some_and(|w| w.collapsed != Some(true))
            }),
            Self::Single(t) => layout.recheck_close(t),
            Self::Workspace(t) => layout.close_workspace(t.workspace).as_ref() == Some(t),
        }
    }

    pub(super) fn request(self, confirmed: bool) -> Request {
        match self {
            Self::Selected(targets) => Request::CloseSelectedTabs { targets, confirmed },
            Self::Single(target) => Request::CloseRestorableTab { target, confirmed },
            Self::Workspace(target) => Request::CloseWorkspace { target, confirmed },
        }
    }
}

impl WorkspaceView {
    fn closing_tab(&self, target: &CloseTarget) -> Option<&Tab> {
        let layout = self.layout.as_ref()?;
        layout
            .tree
            .workspace(target.workspace)?
            .tabs()
            .find(|t| Some(t.id) == target.tab)
    }

    pub(super) fn confirm_close(
        &mut self,
        target: PendingClose,
        busy: &[SessionId],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(layout) = self
            .layout
            .as_ref()
            .filter(|l| target.valid(l) && !window.has_active_dialog(cx))
        else {
            self.message = "Close canceled. Check the workspace and try again.".into();
            cx.notify();
            return;
        };
        let (name, heading, label, detail) = match &target {
            PendingClose::Selected(targets) => (
                format!("{} selected tabs", targets.len()),
                "Close selected tabs?",
                "Close Tabs",
                "Processes may still be running. Tuty will try to stop all terminal sessions in these tabs.".to_owned(),
            ),
            PendingClose::Workspace(t) => {
                let Some(workspace) = layout.tree.workspace(t.workspace) else {
                    return;
                };
                let detail = "Processes may still be running. Closing this workspace closes all its tabs and tools. Tuty will try to stop their terminal sessions.";
                (
                    self.effective_workspace_name(workspace).to_owned(),
                    "Close workspace?",
                    "Close Workspace",
                    detail.to_owned(),
                )
            }
            PendingClose::Single(target) => {
                let Some(tab) = self.closing_tab(target) else {
                    return;
                };
                let name = self.tab_title(tab, cx);
                let (heading, label, detail) = if let Some(pane) = target.pane {
                    let side = if tab.right.is_none() {
                        "this pane".to_owned()
                    } else {
                        format!("the {} pane", super::split::side(tab, pane).to_lowercase())
                    };
                    (
                        "Close pane?",
                        "Close Pane",
                        format!(
                            "A process may still be running in {side}. Tuty will try to stop its session."
                        ),
                    )
                } else if tab.right.is_some() {
                    let activity = if busy.len() > 1 {
                        "Processes may still be running in both panes.".to_owned()
                    } else if let Some((surface, _)) = target
                        .bindings
                        .iter()
                        .find(|(_, id)| id.is_some_and(|id| busy.contains(&id)))
                    {
                        let side = super::split::side(tab, *surface).to_lowercase();
                        format!("A process may still be running in the {side} pane.")
                    } else {
                        "A process may still be running.".to_owned()
                    };
                    let sessions = if target.bindings.iter().all(|(_, id)| id.is_some()) {
                        "both sessions"
                    } else {
                        "the session"
                    };
                    (
                        "Close tab?",
                        "Close Tab",
                        format!("{activity} Tuty will try to stop {sessions}."),
                    )
                } else {
                    (
                        "Close tab?",
                        "Close Tab",
                        "A process may still be running. Tuty will try to stop the session."
                            .to_string(),
                    )
                };

                (name, heading, label, detail)
            }
        };
        // Default to the safe action. Return must never confirm a close
        // just because the user was still typing into the terminal.
        let cancel = cx.focus_handle();
        let initial_focus = cancel.clone();
        let view = cx.weak_entity();
        window.open_dialog(cx, move |dialog, _, cx| {
            let restore = view.clone();
            let view = view.clone();
            let target = target.clone();
            dialog
                .title(heading)
                .width(px(436.))
                .centered()
                .close_button(false)
                .overlay_closable(false)
                .entrance(DialogEntrance::None)
                .on_close(move |_, window, cx| {
                    let restore = restore.clone();
                    window.defer(cx, move |window, cx| {
                        if !window.has_active_dialog(cx) {
                            let _ = restore.update(cx, |view, cx| view.restore_focus(window, cx));
                        }
                    });
                })
                .child(div().truncate().child(name.clone()))
                .child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(detail.clone()),
                )
                .footer(
                    div()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("cancel-close")
                                .label("Cancel")
                                .track_focus(&cancel)
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(Button::new("confirm-close").label(label).danger().on_click(
                            move |_, window, cx| {
                                window.close_dialog(cx);
                                let _ = view.update(cx, |view, cx| {
                                    if view.layout.as_ref().is_some_and(|l| target.valid(l))
                                        && view.connected
                                    {
                                        view.navigate(target.clone().request(true), window, cx);
                                    } else {
                                        view.message =
                                            "The workspace or session changed. Close canceled."
                                                .into();
                                        view.restore_focus(window, cx);
                                        cx.notify();
                                    }
                                });
                            },
                        )),
                )
        });
        initial_focus.focus(window, cx);
    }
}

#[derive(Default)]
pub(super) struct UndoNotice {
    // Capture automatic titles before the old pane disappears. An older
    // notice may become current again when a newer close is undone.
    titles: HashMap<UndoId, (SystemTime, String)>,
    timer: Option<Task<()>>,
}

impl WorkspaceView {
    pub(super) fn sync_undo_notice(&mut self, layout: &Layout, cx: &mut Context<Self>) {
        let next = layout.undoable_close.as_ref();
        if self
            .layout
            .as_ref()
            .and_then(|l| l.undoable_close.as_ref())
            .map(|c| c.id)
            == next.map(|c| c.id)
        {
            return;
        }
        self.undo.timer = None;
        let Some(close) = next else {
            self.undo.titles.clear();
            return;
        };
        let now = SystemTime::now();
        self.undo.titles.retain(|_, (expires, _)| *expires > now);
        let expires = close.undo_expires;
        if let Some(tab) = self.layout.as_ref().and_then(|l| {
            l.tree
                .workspaces
                .iter()
                .flat_map(|w| w.tabs())
                .find(|tab| tab.id == close.undo_tab)
        }) {
            let title = self.tab_title(tab, cx);
            self.undo.titles.insert(close.id, (expires, title));
        }
        self.undo.timer = Some(cx.spawn(async move |view, cx| {
            while let Ok(remaining) = expires.duration_since(SystemTime::now()) {
                cx.background_executor()
                    .timer(remaining.min(Duration::from_millis(100)))
                    .await;
                if view.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        }));
    }

    fn undo_close(&mut self, id: UndoId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(close) = self.layout.as_ref().and_then(|l| l.undoable_close.as_ref()) else {
            return;
        };
        if self.navigation.is_none()
            && self.connected
            && close.id == id
            && close.undo_expires > SystemTime::now()
        {
            Builtin::ReopenClosedTab.record(cx);
            self.navigate(Request::UndoClose { id }, window, cx);
        }
    }

    pub(super) fn undo_notice(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        if !self.connected
            || self.navigation.is_some()
            || self.palette.is_some()
            || self.switcher.is_some()
            || self.rename.is_some()
            || self.menu.is_some()
        {
            return None;
        }
        let close = self.layout.as_ref()?.undoable_close.as_ref()?;
        let remaining = close.undo_expires.duration_since(SystemTime::now()).ok()?;
        let fraction = (remaining.as_secs_f32() / CLOSE_GRACE.as_secs_f32()).min(1.);
        let id = close.id;
        let title = self
            .undo
            .titles
            .get(&id)
            .map_or(&close.undo_title, |(_, title)| title);
        let message = if close.undo_count == 1 {
            format!("Closed “{title}”")
        } else {
            format!("Closed {} tabs including “{title}”", close.undo_count)
        };
        let command = Builtin::ReopenClosedTab;
        let label = if self.available(command, cx) {
            format!("Undo  {}", command.shortcut(cx))
        } else {
            "Undo".to_owned()
        };
        let theme = cx.theme();
        Some(
            div()
                .absolute()
                .top_2()
                .right_2()
                .max_w(relative(0.95))
                .occlude()
                .flex()
                .flex_col()
                .rounded_md()
                .overflow_hidden()
                .shadow_md()
                .bg(theme.popover)
                .text_color(theme.popover_foreground)
                .border_1()
                .border_color(theme.border)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .pl_3()
                        .pr_2()
                        .py_2()
                        .text_sm()
                        .child(
                            self.hint("closed-tab-notice", message.clone())
                                .test_support()
                                .role(Role::Status)
                                .aria_label(message.clone())
                                .min_w_0()
                                .truncate()
                                .child(message),
                        )
                        .child(
                            Button::new(format!("undo-close-{id}"))
                                .small()
                                .primary()
                                .label(label)
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    view.undo_close(id, window, cx);
                                })),
                        ),
                )
                .child(
                    div().w_full().h(px(3.)).bg(theme.border).child(
                        div()
                            .id("undo-time")
                            .test_support()
                            .role(Role::Status)
                            .aria_label(format!(
                                "{} seconds left to undo",
                                remaining.as_secs_f32().ceil()
                            ))
                            .h_full()
                            .w(relative(fraction))
                            .bg(theme.primary),
                    ),
                ),
        )
    }
}
