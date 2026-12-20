//! The window presents a scratch surface whose session is owned by the service.
use super::{Builtin, Pane, WorkspaceView};
use crate::settings::{self, ScratchScope};
use gpui_kit::{
    assets::IconName,
    component::{
        ActiveTheme, Icon, Sizable,
        button::{Button, ButtonVariants},
    },
    *,
};
use std::collections::HashSet;
use tuty_protocol::{AuxiliaryKey, Layout, LayoutAction, Request, SurfaceId};

struct Attached {
    key: AuxiliaryKey,
    surface: SurfaceId,
    pane: Pane,
}

#[derive(Default)]
pub(super) struct Scratch {
    shown: HashSet<AuxiliaryKey>,
    opening: Option<AuxiliaryKey>,
    attached: Option<Attached>,
    expanded: bool,
    height: Option<Pixels>,
    resize: Option<(Pixels, Pixels)>,
}

impl Scratch {
    pub fn surface(&self) -> Option<SurfaceId> {
        self.attached.as_ref().map(|entry| entry.surface)
    }

    pub fn pane(&self, surface: SurfaceId) -> Option<&Pane> {
        self.attached
            .as_ref()
            .filter(|entry| entry.surface == surface)
            .map(|entry| &entry.pane)
    }
}

impl WorkspaceView {
    pub(super) fn clear_scratch_visibility(&mut self, layout: &Layout, cx: &App) {
        if let Some(key) = self.scratch_key(layout, cx) {
            self.scratch.shown.remove(&key);
        }
    }

    fn scratch_key(&self, layout: &Layout, cx: &App) -> Option<AuxiliaryKey> {
        let project = layout.tree.active_workspace();
        let appearance = settings::current(cx);
        let scope = project.map_or(appearance.terminal.scratch_scope, |workspace| {
            settings::projects::scratch_scope(
                appearance,
                &workspace.root,
                self.project_config(workspace.id),
            )
        });
        Some(match scope {
            ScratchScope::Application => AuxiliaryKey::ApplicationScratch,
            ScratchScope::Workspace => AuxiliaryKey::WorkspaceScratch {
                workspace: project?.id,
            },
            ScratchScope::Tab => AuxiliaryKey::TabScratch {
                workspace: project?.id,
                tab: project?.active_tab?,
            },
        })
    }

    pub(crate) fn apply_scratch_scope(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(layout) = self.layout.clone() {
            self.sync_scratch(&layout, window, cx);
        }
        self.restore_focus(window, cx);
        cx.notify();
    }

    pub(super) fn scratch_available(&self, cx: &App) -> bool {
        self.layout
            .as_ref()
            .and_then(|layout| self.scratch_key(layout, cx))
            .is_some()
    }

    pub(super) fn toggle_scratch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(layout) = self.layout.clone() else {
            return;
        };
        let Some(key) = self.scratch_key(&layout, cx) else {
            return;
        };
        if !self.scratch.shown.remove(&key) {
            self.scratch.shown.insert(key);
            if layout
                .tree
                .auxiliary(key)
                .and_then(|id| layout.surface(id)?.session)
                .is_none()
            {
                self.scratch.opening = Some(key);
                self.navigate(
                    Request::OpenAuxiliary {
                        key,
                        cwd: self.active().map(|workspace| {
                            self.project_config(workspace.id)
                                .and_then(|config| config.scratch.directory.clone())
                                .unwrap_or_else(|| workspace.root.clone())
                        }),
                    },
                    window,
                    cx,
                );
                return;
            }
        }
        self.sync_scratch(&layout, window, cx);
        self.restore_focus(window, cx);
        cx.notify();
    }

    pub(super) fn sync_scratch(
        &mut self,
        layout: &Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.scratch.shown.retain(|key| {
            Some(*key) == self.scratch.opening || layout.tree.auxiliary(*key).is_some()
        });
        let next = self
            .scratch_key(layout, cx)
            .filter(|key| self.scratch.shown.contains(key))
            .and_then(|key| {
                let surface = layout.tree.auxiliary(key)?;
                Some((key, surface, layout.surface(surface)?.session?))
            });
        if self
            .scratch
            .attached
            .as_ref()
            .map(|entry| (entry.key, entry.surface, entry.pane.session))
            == next
        {
            return;
        }
        if let Some(old) = self.scratch.attached.take() {
            if layout.tree.workspaces.iter().any(|workspace| {
                workspace
                    .tabs()
                    .any(|tab| tab.surfaces().any(|id| id == old.surface))
            }) && layout
                .surface(old.surface)
                .is_some_and(|info| info.session == Some(old.pane.session))
            {
                // Promotion hands the same controlling attachment to the workspace.
                self.panes.insert(old.surface, old.pane);
            } else {
                old.pane
                    .view
                    .update(cx, |pane, cx| pane.visibility(false, cx));
            }
        }
        self.scratch.resize = None;
        self.scratch.attached = next.map(|(key, surface, session)| Attached {
            key,
            surface,
            pane: self.make_pane(surface, session, window, cx),
        });
    }

    pub(super) fn finish_scratch_open(&mut self, failed: bool) {
        if let Some(key) = self.scratch.opening.take()
            && failed
        {
            self.scratch.shown.remove(&key);
        }
    }

    pub(super) fn hide_scratch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(entry) = &self.scratch.attached {
            self.scratch.shown.remove(&entry.key);
            self.apply_scratch_scope(window, cx);
        }
    }

    pub(super) fn scratch_is_running(&self, cx: &App) -> bool {
        self.scratch
            .attached
            .as_ref()
            .is_some_and(|entry| entry.pane.view.read(cx).running())
    }

    pub(super) fn terminate_scratch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self
            .scratch
            .attached
            .as_ref()
            .filter(|_| self.scratch_is_running(cx))
        else {
            return;
        };
        let surface = entry.surface;
        let id = entry.pane.session;
        settings::confirm_terminate(window, cx, move |view, cx| {
            if view
                .scratch
                .pane(surface)
                .is_some_and(|pane| pane.session == id)
            {
                view.request(Request::Terminate { id }, cx);
            }
        });
    }

    pub(super) fn scratch_panel(&self, window: &Window, cx: &Context<Self>) -> Option<Div> {
        let attachment = self.scratch.attached.as_ref()?;
        let key = attachment.key;
        let surface = attachment.surface;
        let session = attachment.pane.session;
        let workspace = self.active().map(|project| project.id);
        let theme = cx.theme();
        let limit = (window.viewport_size().height - px(64.)).max(px(100.));
        let height = self
            .scratch
            .height
            .unwrap_or(limit * 0.53)
            .clamp(px(100.), limit);
        let exited = attachment.pane.view.read(cx).exited();
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .flex_col()
                .justify_end()
                .p_3()
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .id("scratch-backdrop")
                        .occlude()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|view, _, window, cx| view.toggle_scratch(window, cx)),
                        ),
                )
                .child(
                    div()
                        .id("scratch-terminal")
                        .test_support()
                        .role(Role::Group)
                        .aria_label("Scratch Terminal")
                        .relative()
                        .occlude()
                        .flex()
                        .flex_col()
                        .w_full()
                        .h(if self.scratch.expanded { limit } else { height })
                        .bg(theme.background)
                        .border_1()
                        .border_color(theme.border)
                        .rounded_md()
                        .shadow_lg()
                        .overflow_hidden()
                        .children((!self.scratch.expanded).then(|| {
                            div()
                                .id("scratch-resize")
                                .test_support()
                                .role(Role::Group)
                                .aria_label("Resize Scratch Terminal")
                                .h(px(5.))
                                .w_full()
                                .cursor_row_resize()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |view, event: &MouseDownEvent, _, cx| {
                                        view.scratch.resize = Some((event.position.y, height));
                                        cx.stop_propagation();
                                        cx.notify();
                                    }),
                                )
                        }))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .px_2()
                                .pb_1()
                                .border_b_1()
                                .border_color(theme.border)
                                .child(div().flex_1().truncate().child("Scratch Terminal"))
                                .children(exited.then(|| {
                                    Button::new("restart-scratch")
                                        .small()
                                        .ghost()
                                        .label("Restart")
                                        .on_click(cx.listener(move |view, _, window, cx| {
                                            view.navigate(
                                                Request::OpenAuxiliary { key, cwd: None },
                                                window,
                                                cx,
                                            );
                                        }))
                                }))
                                .children(self.scratch_is_running(cx).then(|| {
                                    Button::new("terminate-scratch")
                                        .small()
                                        .ghost()
                                        .icon(IconName::CircleStop)
                                        .accessibility_label("Terminate Scratch Terminal")
                                        .on_click(cx.listener(|view, _, window, cx| {
                                            view.perform(Builtin::TerminateScratch, window, cx);
                                        }))
                                }))
                                .children(workspace.map(|workspace| {
                                    Button::new("promote-scratch")
                                        .small()
                                        .ghost()
                                        .label("Move to Tab")
                                        .on_click(cx.listener(move |view, _, window, cx| {
                                            view.navigate(
                                                Request::Layout(LayoutAction::PromoteScratch {
                                                    key,
                                                    surface,
                                                    session,
                                                    workspace,
                                                }),
                                                window,
                                                cx,
                                            );
                                        }))
                                }))
                                .child(
                                    Button::new("expand-scratch")
                                        .small()
                                        .ghost()
                                        .icon(Icon::new(IconName::Maximize).small())
                                        .accessibility_label(if self.scratch.expanded {
                                            "Restore Scratch Size"
                                        } else {
                                            "Expand Scratch"
                                        })
                                        .on_click(cx.listener(|view, _, _, cx| {
                                            view.scratch.expanded = !view.scratch.expanded;
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    Button::new("hide-scratch")
                                        .small()
                                        .ghost()
                                        .icon(IconName::ChevronDown)
                                        .accessibility_label("Hide Scratch")
                                        .on_click(cx.listener(|view, _, window, cx| {
                                            view.perform(Builtin::ToggleScratch, window, cx)
                                        })),
                                ),
                        )
                        .child(div().flex_1().min_h_0().child(attachment.pane.view.clone())),
                )
                .children(self.scratch.resize.map(|(origin, start)| {
                    deferred(
                        div()
                            .absolute()
                            .inset_0()
                            .cursor_row_resize()
                            .occlude()
                            .on_mouse_move(cx.listener(
                                move |view, event: &MouseMoveEvent, _, cx| {
                                    if event.pressed_button == Some(MouseButton::Left) {
                                        view.scratch.height = Some(
                                            (start + origin - event.position.y)
                                                .clamp(px(100.), limit),
                                        );
                                    } else {
                                        view.scratch.resize = None;
                                    }
                                    cx.notify();
                                },
                            ))
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(|view, _, _, cx| {
                                    view.scratch.resize = None;
                                    cx.notify();
                                }),
                            )
                            .on_mouse_up_out(
                                MouseButton::Left,
                                cx.listener(|view, _, _, cx| {
                                    view.scratch.resize = None;
                                    cx.notify();
                                }),
                            ),
                    )
                    .with_priority(1)
                })),
        )
    }
}
