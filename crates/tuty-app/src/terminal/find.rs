use super::*;
use crate::workspace::Builtin;
use gpui_kit::component::Selectable;
use gpui_kit::component::input::{Input as Field, InputState};
pub(super) struct Panel {
    input: Entity<InputState>,
    query: String,
    sensitive: bool,
    index: usize,
    pub(super) hits: Option<tuty_session::Matches>,
    task: Option<Task<()>>,
    error: bool,
    _observe: Subscription,
}
impl TerminalView {
    pub(super) fn find_action(
        &mut self,
        action: Builtin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.find.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("Find in terminal"));
            let observe = cx.observe(&input, |view, input, cx| {
                let Some(panel) = view.find.as_mut() else {
                    return;
                };
                let query = input.read(cx).value().to_string();
                if panel.query != query {
                    panel.query = query;
                    panel.index = 0;
                    view.search(cx);
                }
            });
            self.find = Some(Panel {
                input,
                query: String::new(),
                sensitive: false,
                index: 0,
                hits: None,
                task: None,
                error: false,
                _observe: observe,
            });
        }
        let Some(panel) = self.find.as_mut() else {
            return;
        };
        panel.input.read(cx).focus_handle(cx).focus(window, cx);
        if action == Builtin::FindTerminal {
            panel
                .input
                .update(cx, |field, cx| field.select_all(window, cx));
        } else if let Some(hits) = &panel.hits
            && hits.count > 0
        {
            panel.index = (hits.index
                + if action == Builtin::FindPrevious {
                    hits.count - 1
                } else {
                    1
                })
                % hits.count;
            self.search(cx);
        }
        cx.notify();
    }
    pub(super) fn search(&mut self, cx: &mut Context<Self>) {
        let Some(panel) = self.find.as_mut() else {
            return;
        };
        panel.task = None;
        panel.error = false;
        panel.hits = None;
        cx.notify();
        let Some(id) = self.active.as_ref().map(|s| s.id) else {
            return;
        };
        if panel.query.is_empty() {
            return;
        }
        let query = tuty_session::Find {
            text: panel.query.clone(),
            sensitive: panel.sensitive,
            index: panel.index,
        };
        let terminals = cx.global::<crate::Terminals>().0.clone();
        panel.task = Some(cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(80))
                .await;
            let result = cx
                .background_executor()
                .spawn(async move { terminals.find(id, query) })
                .await;
            let _ = view.update(cx, |view, cx| {
                let Some(panel) = view.find.as_mut() else {
                    return;
                };
                match result {
                    Ok(hits)
                        if view
                            .screen
                            .as_ref()
                            .is_some_and(|s| s.revision == hits.revision) =>
                    {
                        let offset = hits.offset;
                        let scroll = hits.count > 0 && offset != view.scroll_offset;
                        panel.index = hits.index;
                        panel.hits = Some(hits);
                        if scroll {
                            view.scroll(offset, cx);
                        }
                    }
                    _ => panel.error = true,
                }
                cx.notify();
            });
        }));
    }
    pub(super) fn find_panel(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let panel = self.find.as_ref()?;
        let label = if panel.error {
            "Unavailable".to_string()
        } else if let Some(h) = &panel.hits {
            format!(
                "{} / {}",
                if h.count == 0 { 0 } else { h.index + 1 },
                h.count
            )
        } else if panel.query.is_empty() {
            String::new()
        } else {
            "…".into()
        };
        Some(
            div()
                .id("terminal-find")
                .absolute()
                .right_2()
                .top_2()
                .w(px(350.))
                .max_w_full()
                .bg(cx.theme().background)
                .rounded_md()
                .p_1()
                .flex()
                .items_center()
                .gap_1()
                .occlude()
                .capture_key_down(cx.listener(|view, event: &KeyDownEvent, w, cx| {
                    match event.keystroke.key.as_str() {
                        "escape" => {
                            view.find = None;
                            view.focus.focus(w, cx);
                            cx.notify();
                        }
                        "enter" => view.find_action(
                            if event.keystroke.modifiers.shift {
                                Builtin::FindPrevious
                            } else {
                                Builtin::FindNext
                            },
                            w,
                            cx,
                        ),
                        _ => return,
                    }
                    cx.stop_propagation();
                }))
                .on_action(cx.listener(|view, _: &CloseWindow, w, cx| {
                    view.find = None;
                    view.focus.focus(w, cx);
                    cx.notify();
                }))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .child(Field::new(&panel.input).small()),
                )
                .child(
                    div()
                        .id("terminal-find-count")
                        .test_support()
                        .role(Role::Status)
                        .aria_label(label.clone())
                        .text_xs()
                        .child(label),
                )
                .child(
                    Button::new("match-case")
                        .small()
                        .ghost()
                        .label("Aa")
                        .selected(panel.sensitive)
                        .on_click(cx.listener(|view, _, _, cx| {
                            if let Some(p) = &mut view.find {
                                p.sensitive = !p.sensitive;
                                p.index = 0;
                                view.search(cx);
                            }
                        })),
                )
                .children(
                    [
                        ("prev", "↑", Builtin::FindPrevious),
                        ("next", "↓", Builtin::FindNext),
                    ]
                    .map(|(id, label, action)| {
                        Button::new(id)
                            .small()
                            .ghost()
                            .label(label)
                            .on_click(cx.listener(move |v, _, w, cx| v.find_action(action, w, cx)))
                    }),
                )
                .child(
                    Button::new("dismiss-find")
                        .small()
                        .ghost()
                        .label("×")
                        .on_click(cx.listener(|view, _, w, cx| {
                            view.find = None;
                            view.focus.focus(w, cx);
                            cx.notify();
                        })),
                )
                .into_any_element(),
        )
    }
}
