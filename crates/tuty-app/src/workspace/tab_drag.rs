use super::{LayoutAction, WorkspaceView};
use gpui_kit::component::ActiveTheme;
use gpui_kit::*;
use tuty_protocol::{TabId, WorkspaceId};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct TabDrag {
    pub workspace: WorkspaceId,
    pub tab: TabId,
}

struct DragLabel(String);

impl Render for DragLabel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .max_w(px(280.))
            .truncate()
            .bg(cx.theme().popover)
            .shadow_md()
            .text_color(cx.theme().popover_foreground)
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
        if self
            .dragged_tab(cx)
            .is_some_and(|drag| drag.workspace == source.workspace && drag.tab != source.tab)
        {
            // Paint the drop targets above the tab's button while a tab is dragged.
            let halves = div()
                .absolute()
                .inset_0()
                .flex()
                .flex_col()
                .children([false, true].map(|after| {
                    div()
                        .id(format!("drop-{}-{after}", source.tab))
                        .flex_1()
                        .min_w_0()
                        .min_h_0()
                        .drag_over::<TabDrag>(move |style, _, _, cx| {
                            let accent = cx.theme().primary;
                            if after {
                                style.border_b_2().border_color(accent)
                            } else {
                                style.border_t_2().border_color(accent)
                            }
                        })
                        .on_drop(cx.listener(move |view, drag: &TabDrag, _, cx| {
                            view.move_tab(*drag, Some(source.tab), after, cx);
                        }))
                }));
            // Callers append their tab controls after this container is built.
            // Deferred painting keeps the hit zones above those controls.
            container.child(deferred(halves).with_priority(1))
        } else {
            container
        }
    }

    pub(super) fn move_tab(
        &mut self,
        source: TabDrag,
        anchor: Option<TabId>,
        after: bool,
        cx: &mut Context<Self>,
    ) {
        self.tab_drag = None;
        let action = LayoutAction::MoveTab {
            workspace: source.workspace,
            tab: source.tab,
            anchor,
            after,
        };
        self.action(action, cx);
        cx.notify();
    }
}
