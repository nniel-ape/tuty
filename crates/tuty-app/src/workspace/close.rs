//! An explicit close can stop jobs. The server checks for activity on the
//! original sessions, and validates the same bindings again after consent.
use super::WorkspaceView;
use gpui_kit::{
    component::{
        ActiveTheme, WindowExt,
        button::{Button, ButtonVariants},
        dialog::DialogEntrance,
    },
    *,
};
use tuty_protocol::{CloseTarget, Layout, Request, SessionId, SurfaceId, Tab, WorkspaceClose};

#[derive(Clone)]
pub(crate) enum PendingClose {
    Single(CloseTarget),
    Workspace(WorkspaceClose),
}

impl PendingClose {
    pub(super) fn surfaces(&self) -> impl Iterator<Item = SurfaceId> + '_ {
        let targets = match self {
            Self::Single(t) => std::slice::from_ref(t),
            Self::Workspace(t) => t.targets.as_slice(),
        };
        targets
            .iter()
            .flat_map(|t| t.bindings.iter().map(|(id, _)| *id))
    }

    pub(super) fn valid(&self, layout: &Layout) -> bool {
        match self {
            Self::Single(t) => layout.recheck_close(t),
            Self::Workspace(t) => layout.close_workspace(t.workspace).as_ref() == Some(t),
        }
    }

    pub(super) fn request(self, confirmed: bool) -> Request {
        match self {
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
            PendingClose::Workspace(t) => {
                let Some(workspace) = layout.tree.workspace(t.workspace) else {
                    return;
                };
                let detail = "Processes may still be running. Closing this workspace closes all its tabs and tools and stops their terminal sessions.";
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
                            "A process may still be running in {side}. Closing it stops its session."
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
                        format!("{activity} Closing this tab stops {sessions}."),
                    )
                } else {
                    (
                        "Close tab?",
                        "Close Tab",
                        "A process may still be running. Closing this tab stops the session."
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
