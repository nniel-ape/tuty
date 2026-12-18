use super::{LayoutAction, Request, WorkspaceView};
use gpui_kit::component::ActiveTheme;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use tuty_protocol::{TabId, WorkspaceId};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct TabDrag {
    pub workspace: WorkspaceId,
    pub tab: TabId,
    pub overlay: bool,
}

struct DragLabel(String);

impl Render for DragLabel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .border_1()
            .border_color(cx.theme().border)
            .rounded_md()
            .px_3()
            .py_1()
            .child(self.0.clone())
    }
}

impl WorkspaceView {
    pub(super) fn dragged_tab(&self, cx: &App) -> Option<TabDrag> {
        self.tab_drag.filter(|_| cx.has_active_drag())
    }

    pub(super) fn tab_drag_source(
        &self,
        source: TabDrag,
        title: String,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let view = cx.weak_entity();
        let container = div()
            .id(format!("drag-tab-{}", source.tab))
            .relative()
            .min_w_0()
            .on_drag(source, move |source, _, _, cx| {
                let _ = view.update(cx, |view, cx| {
                    view.tab_drag = Some(*source);
                    cx.notify();
                });
                cx.new(|_| DragLabel(title.clone()))
            });
        if self.dragged_tab(cx).is_some_and(|drag| {
            drag.workspace == source.workspace
                && drag.tab != source.tab
                && drag.overlay == source.overlay
        }) {
            // Paint the drop targets above the tab's button while a tab is dragged.
            let halves = div()
                .absolute()
                .inset_0()
                .flex()
                .when(!source.overlay, |this| this.flex_col())
                .children([false, true].map(|after| {
                    div()
                        .id(format!("drop-{}-{after}", source.tab))
                        .flex_1()
                        .min_w_0()
                        .min_h_0()
                        .drag_over::<TabDrag>(move |style, _, _, cx| {
                            let accent = cx.theme().primary;
                            match (source.overlay, after) {
                                (true, false) => style.border_l_2().border_color(accent),
                                (true, true) => style.border_r_2().border_color(accent),
                                (false, false) => style.border_t_2().border_color(accent),
                                (false, true) => style.border_b_2().border_color(accent),
                            }
                        })
                        .on_drop(cx.listener(move |view, drag: &TabDrag, window, cx| {
                            view.move_tab(
                                *drag,
                                source.overlay,
                                Some(source.tab),
                                after,
                                window,
                                cx,
                            );
                        }))
                }));
            // Callers append their tab controls after this container is built.
            // Deferred painting keeps the hit zones above those controls.
            container.child(deferred(halves).with_priority(1))
        } else {
            container
        }
    }

    pub(super) fn tab_transfer_target(
        &self,
        cx: &Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let source = self.dragged_tab(cx)?;
        let label = if source.overlay {
            "Move to Workspace"
        } else {
            "Move to Overlay"
        };
        Some(
            div()
                .id("transfer-tab")
                .test_support()
                .role(Role::Group)
                .aria_label(label)
                .flex_shrink_0()
                .rounded_md()
                .border_1()
                .border_color(cx.theme().border)
                .px_2()
                .text_sm()
                .child(label)
                .drag_over::<TabDrag>(|style, _, _, cx| style.border_color(cx.theme().primary))
                .on_drop(cx.listener(|view, drag: &TabDrag, window, cx| {
                    view.move_tab(*drag, !drag.overlay, None, false, window, cx);
                })),
        )
    }

    pub(super) fn close_tab(
        &mut self,
        source: TabDrag,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.navigate(
            Request::Layout(LayoutAction::CloseTab {
                workspace: source.workspace,
                tab: source.tab,
            }),
            window,
            cx,
        );
    }

    pub(super) fn move_tab(
        &mut self,
        source: TabDrag,
        to_overlay: bool,
        anchor: Option<TabId>,
        after: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.tab_drag = None;
        let action = LayoutAction::MoveTab {
            workspace: source.workspace,
            tab: source.tab,
            from_overlay: source.overlay,
            to_overlay,
            anchor,
            after,
        };
        if source.overlay == to_overlay {
            self.action(action, cx);
        } else {
            self.navigate(Request::Layout(action), window, cx);
        }
        cx.notify();
    }
}
