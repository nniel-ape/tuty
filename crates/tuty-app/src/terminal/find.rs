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
    scanning: bool,
    pending: Option<Duration>,
    pub(super) viewport: Option<Arc<Screen>>,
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
                    view.edit_search(cx);
                }
            });
            self.find = Some(Panel {
                input,
                query: String::new(),
                sensitive: false,
                index: 0,
                hits: None,
                task: None,
                scanning: false,
                pending: None,
                viewport: None,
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
            panel.index = (panel.index
                + if action == Builtin::FindPrevious {
                    hits.count - 1
                } else {
                    1
                })
                % hits.count;
            self.schedule_search(Duration::ZERO, cx);
        }
        cx.notify();
    }

    fn edit_search(&mut self, cx: &mut Context<Self>) {
        if let Some(panel) = &mut self.find {
            panel.hits = None;
            panel.viewport = None;
            panel.error = false;
        }
        cx.notify();
        self.schedule_search(Duration::from_millis(80), cx);
    }

    pub(super) fn refresh_search(&mut self, cx: &mut Context<Self>) {
        let Some(panel) = &self.find else { return };
        if panel.task.is_none()
            && panel.hits.as_ref().is_none_or(|hits| {
                self.screen
                    .as_ref()
                    .is_some_and(|screen| hits.revision < screen.revision)
            })
        {
            self.schedule_search(Duration::from_millis(100), cx);
        }
    }

    pub(super) fn visible_screen(&self) -> Option<&Arc<Screen>> {
        let live = self.screen.as_ref()?;
        // A history result and its highlights are one snapshot. Keep the
        // live stream running independently for input, resize and dismissal.
        self.find
            .as_ref()
            .and_then(|panel| panel.viewport.as_ref())
            .filter(|frame| {
                frame.size == live.size
                    && !live.modes.alternate_screen
                    && frame.scroll_offset == self.scroll_offset
                    && frame.history_lines <= live.history_lines
            })
            .or(Some(live))
    }

    fn schedule_search(&mut self, delay: Duration, cx: &mut Context<Self>) {
        let Some(panel) = &mut self.find else { return };
        // Replace a pending timer on user input, but never start a second
        // history scan. A running scan checks for edits when it completes.
        if panel.scanning {
            panel.pending = Some(delay);
            return;
        }
        panel.task = None;
        let Some(id) = self.active.as_ref().map(|s| s.id) else {
            return;
        };
        if panel.query.is_empty() {
            return;
        }
        let terminals = cx.global::<crate::Terminals>().0.clone();
        panel.task = Some(cx.spawn(async move |view, cx| {
            cx.background_executor().timer(delay).await;
            let Ok(Some(query)) = view.update(cx, |view, _| {
                let panel = view.find.as_mut()?;
                panel.scanning = true;
                Some(tuty_session::Find {
                    text: panel.query.clone(),
                    sensitive: panel.sensitive,
                    index: panel.index,
                })
            }) else {
                return;
            };
            let result = cx
                .background_executor()
                .spawn(async move { terminals.find(id, query) })
                .await;
            let _ = view.update(cx, |view, cx| {
                let Some(panel) = view.find.as_mut() else {
                    return;
                };
                panel.task = None;
                panel.scanning = false;
                if let Some(delay) = panel.pending.take() {
                    view.schedule_search(delay, cx);
                    return;
                }
                panel.error = false;
                match result {
                    Ok(mut hits) => {
                        let offset = hits.offset;
                        let scroll = hits.count > 0 && offset != view.scroll_offset;
                        panel.viewport = hits
                            .viewport
                            .take()
                            .map(|screen| Arc::new(Screen::from(*screen)));
                        panel.index = hits.index;
                        panel.hits = Some(hits);
                        if scroll {
                            view.scroll(offset, cx);
                        }
                        view.update_selection();
                        view.refresh_search(cx);
                    }
                    Err(tuty_protocol::ErrorCode::StaleScreen) => {
                        view.schedule_search(Duration::from_millis(100), cx)
                    }
                    Err(_) => panel.error = true,
                }
                cx.notify();
            });
        }));
    }
    fn dismiss_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find = None;
        // A different pane may have become active while this panel was open.
        // Return keyboard focus and the host's command target together.
        self.activate(window, cx);
        cx.notify();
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
                            view.dismiss_find(w, cx);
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
                    view.dismiss_find(w, cx);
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
                                view.edit_search(cx);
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
                            view.dismiss_find(w, cx);
                        })),
                )
                .into_any_element(),
        )
    }
}
