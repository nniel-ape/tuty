//! Text document status and navigation within the live buffer.
use super::{Buffer, Document, Editor, Target, navigation::Visit};
use gpui_kit::{
    component::{
        ActiveTheme, WindowExt,
        button::Button,
        dialog::DialogEntrance,
        input::{Input, InputEvent, InputState, Position, Rope, RopeExt},
        tooltip::Tooltip,
    },
    prelude::FluentBuilder,
    *,
};
use std::{cell::Cell, ops::Range, rc::Rc};

fn destination(value: &str) -> Option<Position> {
    let (line, column) = value.split_once(':').unwrap_or((value, "1"));
    let line = line.trim().parse::<u32>().ok()?.checked_sub(1)?;
    let column = column.trim().parse::<u32>().ok()?.checked_sub(1)?;
    Some(Position::new(line, column))
}

fn selection_size(text: &Rope, selections: Vec<(Range<usize>, bool)>) -> Option<(usize, usize)> {
    let mut ranges: Vec<_> = selections
        .into_iter()
        .map(|(range, _)| range)
        .filter(|range| !range.is_empty())
        .collect();
    ranges.sort_unstable_by_key(|range| range.start);
    let mut characters = 0;
    let mut lines = 0;
    let mut next_line = 0;
    for range in ranges {
        characters += text.byte_to_char_idx(range.end) - text.byte_to_char_idx(range.start);
        let first = text.offset_to_point(range.start).row;
        let last = text.offset_to_point(range.end - 1).row + 1;
        lines += last.saturating_sub(first.max(next_line));
        next_line = next_line.max(last);
    }
    (characters != 0).then_some((characters, lines))
}

impl Editor {
    pub(super) fn status_bar(
        &self,
        buffer: &Buffer,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let path = buffer.source.path.clone();
        let label = path
            .strip_prefix(&self.root)
            .unwrap_or(&path)
            .display()
            .to_string();
        let absolute = path.display().to_string();
        let hint = format!(
            "{} · {absolute}",
            if path.starts_with(&self.root) {
                "Reveal Active File"
            } else {
                "Copy Path"
            }
        );
        let state = buffer.input.read(cx);
        let position = state.cursor_position();
        let cursor = format!("{}:{}", position.line + 1, position.character + 1);
        let eol = buffer.endings.label();
        let selection =
            selection_size(state.text(), state.selections()).map(|(characters, lines)| {
                format!(
                    "{characters} {} · {lines} {}",
                    if characters == 1 { "char" } else { "chars" },
                    if lines == 1 { "line" } else { "lines" }
                )
            });
        let theme = cx.theme();
        div()
            .h(px(24.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .text_xs()
            .bg(theme.sidebar)
            .border_t_1()
            .border_color(theme.border)
            .text_color(theme.muted_foreground)
            .child(
                div()
                    .id("editor-path")
                    .test_support()
                    .role(Role::Button)
                    .aria_label(label.clone())
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .cursor_pointer()
                    .hover(|style| style.text_color(theme.foreground))
                    .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
                    .child(label)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        if path.starts_with(&view.root) {
                            view.project.show_tree = Some(true);
                            view.reveal_file(&path, cx);
                            cx.notify();
                        } else {
                            cx.write_to_clipboard(ClipboardItem::new_string(absolute.clone()));
                        }
                    })),
            )
            .when(buffer.saving, |row| row.child("Saving…"))
            .children(
                buffer
                    .lsp
                    .as_ref()
                    .map(|binding| self.server_status(binding, cx)),
            )
            .child(
                div()
                    .id("editor-endings")
                    .test_support()
                    .role(Role::Label)
                    .aria_label(eol)
                    .flex_shrink_0()
                    .child(eol),
            )
            .children(selection.map(|selection| {
                div()
                    .id("editor-selection")
                    .test_support()
                    .role(Role::Status)
                    .aria_label(selection.clone())
                    .min_w_0()
                    .truncate()
                    .child(selection)
            }))
            .child(
                div()
                    .id("editor-position")
                    .test_support()
                    .role(Role::Button)
                    .aria_label(cursor.clone())
                    .flex_shrink_0()
                    .cursor_pointer()
                    .hover(|style| style.text_color(theme.foreground))
                    .tooltip(|window, cx| {
                        Tooltip::new("Go to Line and Column  ⌃G").build(window, cx)
                    })
                    .child(cursor)
                    .on_click(cx.listener(|view, _, window, cx| view.go_to_line(window, cx))),
            )
            .child(div().min_w_0().truncate().child(state.language_name()))
    }

    pub(super) fn go_to_line(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.has_active_dialog(cx) {
            return;
        }
        let Some(buffer) = self.current() else { return };
        let id = buffer.input.entity_id();
        self.remember_picker();
        self.dismiss_document_switcher();
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Line or line:column"));
        let error = cx.new(|_| false);
        let error_state = error.clone();
        let editor = cx.weak_entity();
        let accepted = Rc::new(Cell::new(false));
        let apply = move |input: &Entity<InputState>, window: &mut Window, cx: &mut App| {
            let Some(position) = destination(input.read(cx).value().as_str()) else {
                error_state.update(cx, |visible, cx| {
                    *visible = true;
                    cx.notify();
                });
                return;
            };
            if accepted.replace(true) {
                return;
            }
            window.close_dialog(cx);
            let _ = editor.update(cx, |view, cx| {
                if view.shown
                    && view.document().map(Document::id) == Some(id)
                    && let Some(index) = view.active
                {
                    let origin = view.location(cx);
                    view.loading = None;
                    view.focus.focus(window, cx);
                    view.finish_visit(
                        index,
                        Some(Target::Stored(position)),
                        Visit::Open,
                        origin,
                        window,
                        cx,
                    );
                }
            });
        };
        let enter = apply.clone();
        cx.subscribe_in(
            &input,
            window,
            move |_, field, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let field = field.clone();
                    let enter = enter.clone();
                    window.defer(cx, move |window, cx| enter(&field, window, cx));
                }
            },
        )
        .detach();
        window.open_dialog(cx, move |dialog, _, cx| {
            let apply = apply.clone();
            let submit = apply.clone();
            let enter_input = input.clone();
            let button_input = input.clone();
            dialog
                .title("Go to Line and Column")
                .width(px(350.))
                .centered()
                .entrance(DialogEntrance::None)
                .on_ok(move |_, window, cx| {
                    let submit = submit.clone();
                    let input = enter_input.clone();
                    window.defer(cx, move |window, cx| submit(&input, window, cx));
                    false
                })
                .child(Input::new(&input).aria_label("Line or line:column"))
                .when(*error.read(cx), |dialog| {
                    let hint = "Enter a line and optional column using positive numbers.";
                    dialog.child(
                        div()
                            .id("editor-go-to-error")
                            .test_support()
                            .role(Role::Status)
                            .aria_label(hint)
                            .text_sm()
                            .text_color(cx.theme().danger)
                            .child(hint),
                    )
                })
                .footer(
                    Button::new("editor-go-to-line-submit")
                        .label("Go")
                        .on_click(move |_, window, cx| {
                            apply(&button_input, window, cx);
                        }),
                )
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{Position, Rope, destination, selection_size};

    #[test]
    fn line_and_column_are_one_based() {
        assert_eq!(destination("2"), Some(Position::new(1, 0)));
        assert_eq!(destination(" 3 : 7 "), Some(Position::new(2, 6)));
        assert_eq!(destination("0:1"), None);
        assert_eq!(destination("3:0"), None);
        assert_eq!(destination("3:4:5"), None);
    }

    #[test]
    fn selection_counts_scalars_and_distinct_lines() {
        let text = Rope::from("a界b\nc🦀d\n");
        assert_eq!(
            selection_size(&text, vec![(1..4, false), (4..5, false)]),
            Some((2, 1))
        );
        assert_eq!(
            selection_size(&text, vec![(1..6, false), (7..11, true)]),
            Some((4, 2))
        );
        assert_eq!(selection_size(&text, vec![(0..0, false)]), None);
    }
}
