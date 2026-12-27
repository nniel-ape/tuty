//! Terminal key routing and native text services for the local IME composition.
use super::TerminalView;
use gpui_kit::{
    Bounds, ClipboardItem, Context, EntityInputHandler, Pixels, Point, UTF16Selection, Window,
    point, size,
};
use std::ops::Range;
use tuty_protocol::Input;

/// Run after Kit initialization, before registering Tuty actions. GPUI resolves
/// actions before key-down listeners. Shadow inherited shortcuts only in terminal
/// focus, including complete sequences so their prefixes never delay typing.
pub(crate) fn bind_input(cx: &mut gpui_kit::App) {
    use gpui_kit::{
        KeyBinding, KeyBindingContextPredicate, KeyContext, NoAction,
        component::menu::ShowContextMenu,
    };
    use std::{collections::BTreeSet, rc::Rc};

    let os = cx.platform_info().os;
    let root = [
        KeyContext::new_with_defaults(os),
        KeyContext::parse("Root").expect("valid Kit root context"),
    ];
    let terminal =
        Rc::new(KeyBindingContextPredicate::parse("Terminal").expect("valid terminal context"));
    let shortcuts: BTreeSet<_> = cx
        .key_bindings()
        .borrow()
        .bindings()
        .filter(|binding| {
            binding
                .predicate()
                .is_none_or(|p| p.depth_of(&root).is_some())
        })
        .filter(|binding| !binding.action().as_any().is::<ShowContextMenu>())
        .filter(|binding| {
            binding
                .keystrokes()
                .first()
                .is_some_and(|key| !key.modifiers().platform)
        })
        .map(|binding| {
            binding
                .keystrokes()
                .iter()
                .map(|key| key.unparse(os))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect();
    let bindings: Vec<_> = shortcuts
        .iter()
        .map(|keys| {
            KeyBinding::load(
                keys,
                Box::new(NoAction {}),
                Some(terminal.clone()),
                false,
                None,
                cx,
            )
            .expect("GPUI must parse its own serialized key bindings")
        })
        .collect();
    cx.bind_keys(bindings);
}

impl EntityInputHandler for TerminalView {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let bytes = utf16_range(&self.composition, range);
        let start = self.composition[..bytes.start].encode_utf16().count();
        let end = self.composition[..bytes.end].encode_utf16().count();
        *actual = Some(start..end);
        Some(self.composition[bytes].into())
    }
    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.composition_selection.clone(),
            reversed: false,
        })
    }
    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.clone()
    }
    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = std::mem::take(&mut self.composition);
        self.marked = None;
        self.composition_selection = 0..0;
        if !text.is_empty() {
            self.send_input(Input::Text(text), cx);
        }
        window.notify_text_input_changed(&self.focus);
        cx.notify();
    }
    fn paste(&mut self, item: ClipboardItem, _: &mut Window, cx: &mut Context<Self>) {
        self.paste_item(item, super::paste::Kind::Normal, cx);
    }
    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let replacement = range
            .or_else(|| self.marked.clone())
            .unwrap_or(self.composition_selection.clone());
        let bytes = utf16_range(&self.composition, replacement);
        self.composition.replace_range(bytes, text);
        let committed = std::mem::take(&mut self.composition);
        self.marked = None;
        self.composition_selection = 0..0;
        if !committed.is_empty() {
            self.send_input(Input::Text(committed), cx);
        }
        window.notify_text_input_changed(&self.focus);
        cx.notify();
    }
    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selection: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let replacement = range
            .or_else(|| self.marked.clone())
            .unwrap_or(self.composition_selection.clone());
        let bytes = utf16_range(&self.composition, replacement);
        let start = self.composition[..bytes.start].encode_utf16().count();
        self.composition.replace_range(bytes, text);
        let length = text.encode_utf16().count();
        self.marked = (!text.is_empty()).then_some(start..start + length);
        self.composition_selection = selection
            .map(|r| start + r.start.min(length)..start + r.end.min(length))
            .unwrap_or(start + length..start + length);
        window.notify_text_input_changed(&self.focus);
        cx.notify();
    }
    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let cursor = &self.screen.as_ref()?.cursor;
        Some(Bounds::new(
            point(
                self.bounds.left() + self.cell_width * cursor.column as f32,
                self.bounds.top() + self.cell_height * cursor.row as f32,
            ),
            size(self.cell_width, self.cell_height),
        ))
    }
    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.composition_selection.end)
    }
    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.composition.encode_utf16().count())
    }
    fn set_selected_text_range(
        &mut self,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let length = self.composition.encode_utf16().count();
        self.composition_selection = range.start.min(length)..range.end.min(length);
        window.notify_text_selection_changed(&self.focus);
        cx.notify();
    }
    fn accepts_text_input(&self, _: &mut Window, _: &mut Context<Self>) -> bool {
        self.running()
    }
}
/// Snap surrogate-interior positions to a character boundary, including reversed ranges.
fn utf16_range(text: &str, range: Range<usize>) -> Range<usize> {
    let boundary = |offset| {
        let mut units = 0;
        for (byte, ch) in text.char_indices() {
            if units >= offset {
                return byte;
            }
            units += ch.len_utf16();
        }
        text.len()
    };
    let a = boundary(range.start);
    let b = boundary(range.end);
    a.min(b)..a.max(b)
}
#[cfg(test)]
mod tests {
    #[test]
    fn utf16_ranges_do_not_split_surrogates() {
        assert_eq!(super::utf16_range("a😀界", 1..3), 1..5);
        assert_eq!(super::utf16_range("a😀界", 2..99), 5..8);
        assert_eq!(
            super::utf16_range("abc", std::ops::Range { start: 3, end: 1 }),
            1..3
        );
    }
}

#[cfg(test)]
mod workflows {
    use crate::{
        Copy, Paste, SelectScreen,
        connection::{Command, Connection, Updates},
        terminal::TerminalView,
    };
    use gpui_kit::{ClipboardItem, EntityInputHandler, TestAppContext, WindowHandle};
    use std::{
        path::PathBuf,
        sync::{
            Arc,
            mpsc::{Receiver, TryRecvError},
        },
    };
    use tuty_protocol::{Input, Request, SessionId, SessionInfo, Size, Status};
    use tuty_terminal::Terminal;

    fn terminal(
        cx: &mut TestAppContext,
    ) -> (WindowHandle<TerminalView>, Receiver<Command>, SessionId) {
        cx.update(gpui_kit::init);
        let (connection, requests) = Connection::for_test();
        let id = SessionId::new();
        let handle = cx.add_window(|window, cx| {
            crate::settings::Startup::for_test().install(window, cx);
            running_view(connection, id, window, cx)
        });
        (handle, requests, id)
    }

    fn running_view(
        connection: Connection,
        id: SessionId,
        window: &mut gpui_kit::Window,
        cx: &mut gpui_kit::Context<TerminalView>,
    ) -> TerminalView {
        let mut emulator = Terminal::new(Size::default());
        emulator.advance("界e\u{301}\r\nnext".as_bytes());
        let screen = Arc::new(tuty_session::Frame::from(
            emulator.screen(0, Status::Running),
        ));
        let mut view = TerminalView::with_connection(connection, window, cx);
        view.apply(
            Updates {
                active: Some(SessionInfo {
                    id,
                    pid: 1,
                    cwd: PathBuf::from("/tmp"),
                    title: "Test".into(),
                    status: Status::Running,
                }),
                connected: Some(true),
                screen: Some(screen),
                ..Updates::default()
            },
            cx,
        );
        view
    }

    #[gpui_kit::test]
    fn delayed_frame_does_not_rewind_scroll_target(cx: &mut TestAppContext) {
        let (handle, _requests, _) = terminal(cx);
        cx.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    let mut frame = view.screen.as_deref().unwrap().clone();
                    frame.history_lines = 100;
                    let mut deliver =
                        |offset,
                         view: &mut TerminalView,
                         cx: &mut gpui_kit::Context<TerminalView>| {
                            frame.scroll_offset = offset;
                            view.apply(
                                Updates {
                                    screen: Some(Arc::new(frame.clone())),
                                    ..Default::default()
                                },
                                cx,
                            );
                        };
                    deliver(0, view, cx);
                    view.scroll(10, cx);
                    view.scroll(20, cx);
                    deliver(10, view, cx);
                    assert_eq!(view.scroll_offset, 20);
                    view.send_input(Input::Text("x".into()), cx);
                    deliver(20, view, cx);
                    assert_eq!(view.scroll_offset, 0);
                })
                .unwrap()
        });
    }

    #[gpui_kit::test]
    fn terminal_owns_navigation_keys(cx: &mut TestAppContext) {
        use gpui_kit::{AppContext, KeyBinding, base::Root};
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.bind_keys([
                KeyBinding::new("f5", Copy, None),
                KeyBinding::new("f6 f7", Paste, Some("Root")),
            ]);
            super::bind_input(cx);
            crate::workspace::bind(cx);

            use gpui_kit::{KeyContext, Keystroke, component::menu::ShowContextMenu};
            let map = cx.key_bindings();
            let map = map.borrow();
            let root = KeyContext::parse("Root").unwrap();
            let f5 = Keystroke::parse("f5").unwrap();
            assert!(
                !map.bindings_for_input(&[f5], std::slice::from_ref(&root))
                    .0
                    .is_empty()
            );
            for terminal in ["Terminal", "Terminal StandaloneTerminal"] {
                let path = [root.clone(), KeyContext::parse(terminal).unwrap()];
                for binding in map.bindings() {
                    let Some(first) = binding.keystrokes().first() else {
                        continue;
                    };
                    if first.modifiers().platform {
                        continue;
                    }
                    let (actions, pending) =
                        map.bindings_for_input(std::slice::from_ref(first), &path);
                    assert!(!pending, "terminal key delayed: {first:?}");
                    assert!(
                        actions
                            .iter()
                            .all(|b| b.action().as_any().is::<ShowContextMenu>()),
                        "terminal key intercepted: {first:?}"
                    );
                }
            }
        });
        let (connection, requests) = Connection::for_test();
        let id = SessionId::new();
        let window = cx.add_window(|window, cx| {
            crate::settings::Startup::for_test().install(window, cx);
            let view = cx.new(|cx| running_view(connection, id, window, cx));
            Root::new(view, window, cx)
        });
        cx.simulate_keystrokes(
            window.into(),
            "shift-tab tab shift-enter enter cmd-shift-enter f5 f6 f7",
        );
        let keys: Vec<_> = requests
            .try_iter()
            .filter_map(|command| match command {
                Command::Request(Request::Input {
                    id: target,
                    input: Input::Key(key),
                }) => {
                    assert_eq!(target, id);
                    Some((key.name, key.shift))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            keys,
            [
                ("tab".to_owned(), true),
                ("tab".to_owned(), false),
                ("enter".to_owned(), true),
                ("enter".to_owned(), false),
                ("f5".into(), false),
                ("f6".into(), false),
                ("f7".into(), false)
            ]
        );
    }

    #[gpui_kit::test]
    fn terminal_command_backspace_sends_line_kill(cx: &mut TestAppContext) {
        let (window, requests, id) = terminal(cx);
        cx.simulate_keystrokes(window.into(), "backspace cmd-backspace cmd-shift-backspace");
        let emulator = Terminal::new(Size::default());
        let bytes: Vec<_> = requests
            .try_iter()
            .filter_map(|command| match command {
                Command::Request(Request::Input {
                    id: target,
                    input: input @ Input::Key(_),
                }) => {
                    assert_eq!(target, id);
                    Some(emulator.input(input))
                }
                _ => None,
            })
            .collect();
        assert_eq!(bytes, [vec![0x7f], vec![0x15]]);
    }

    fn next_text_input(requests: &Receiver<Command>) -> Result<Command, TryRecvError> {
        loop {
            let command = requests.try_recv()?;
            if matches!(
                command,
                Command::Request(Request::Input {
                    input: Input::Text(_) | Input::Paste(_),
                    ..
                })
            ) {
                return Ok(command);
            }
        }
    }

    #[gpui_kit::test]
    fn oversized_right_click_paste_never_reaches_the_connection(cx: &mut TestAppContext) {
        let (handle, requests, _) = terminal(cx);
        cx.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    view.send_input(
                        Input::RightClickPaste {
                            text: "x".repeat(tuty_protocol::MAX_INPUT + 1),
                            column: 0,
                            row: 0,
                            alt: false,
                            control: false,
                        },
                        cx,
                    );
                    assert!(view.message.contains("limit"));
                    assert!(!requests.try_iter().any(|command| matches!(
                        command,
                        Command::Request(Request::Input {
                            input: Input::RightClickPaste { .. },
                            ..
                        })
                    )));
                    view.send_input(Input::Text("x".into()), cx);
                    assert!(next_text_input(&requests).is_ok());
                })
                .unwrap();
        });
    }

    #[gpui_kit::test]
    fn right_click_reports_a_pair_only_in_mouse_mode(cx: &mut TestAppContext) {
        let (handle, requests, id) = terminal(cx);
        cx.update(|cx| {
            handle
                .update(cx, |view, window, cx| {
                    let mut screen = (**view.screen.as_ref().unwrap()).clone();
                    screen.modes.mouse = true;
                    view.screen = Some(Arc::new(screen));
                    let mut down = gpui_kit::MouseDownEvent {
                        button: gpui_kit::MouseButton::Right,
                        ..Default::default()
                    };
                    let up = gpui_kit::MouseUpEvent {
                        button: gpui_kit::MouseButton::Right,
                        ..Default::default()
                    };
                    view.right_down(&down, window, cx);
                    view.right_up(&up, window, cx);
                    down.modifiers.shift = true;
                    view.right_down(&down, window, cx);
                    view.right_up(&up, window, cx);
                    let clicks: Vec<_> = requests
                        .try_iter()
                        .filter_map(|command| match command {
                            Command::Request(Request::Input {
                                id: target,
                                input:
                                    Input::Mouse {
                                        button, release, ..
                                    },
                            }) => Some((target, button, release)),
                            _ => None,
                        })
                        .collect();
                    assert_eq!(clicks, [(id, 2, false), (id, 2, true)]);
                })
                .unwrap()
        });
    }

    #[gpui_kit::test]
    fn composition_sends_only_committed_text(cx: &mut TestAppContext) {
        let (handle, requests, id) = terminal(cx);
        cx.update(|cx| {
            handle
                .update(cx, |view, window, cx| {
                    view.replace_and_mark_text_in_range(None, "に😀", Some(3..3), window, cx);
                    assert_eq!(view.marked_text_range(window, cx), Some(0..3));
                    assert_eq!(view.composition, "に😀");
                    assert!(matches!(
                        next_text_input(&requests),
                        Err(TryRecvError::Empty)
                    ));

                    view.replace_and_mark_text_in_range(None, "", None, window, cx);
                    assert!(view.marked_text_range(window, cx).is_none());
                    assert!(view.composition.is_empty());
                    assert!(matches!(
                        next_text_input(&requests),
                        Err(TryRecvError::Empty)
                    ));

                    view.replace_and_mark_text_in_range(None, "にほん", None, window, cx);
                    view.replace_text_in_range(None, "日本", window, cx);
                    assert!(view.composition.is_empty());
                    assert!(
                        matches!(next_text_input(&requests), Ok(Command::Request(Request::Input {
                id: target, input: Input::Text(text),
            })) if target == id && text == "日本")
                    );
                    assert!(matches!(
                        next_text_input(&requests),
                        Err(TryRecvError::Empty)
                    ));
                })
                .unwrap()
        });
    }

    #[gpui_kit::test]
    fn command_click_emits_plain_and_osc_links_with_output_directories(cx: &mut TestAppContext) {
        use crate::terminal::PaneEvent;
        use gpui_kit::{Bounds, MouseButton, MouseDownEvent, point, px, size};
        let (handle, _requests, _) = terminal(cx);
        let (tx, rx) = std::sync::mpsc::channel();
        cx.update(|cx| {
            handle
                .update(cx, |view, window, cx| {
                    cx.subscribe_self(move |_, event: &PaneEvent, _| {
                        if let PaneEvent::Open(link) = event {
                            tx.send(link.clone()).unwrap();
                        }
                    })
                    .detach();
                    let mut emulator = Terminal::new(Size::default());
                    emulator.advance_in(b"page.html?a=1&b=2#part\r\n", "/original".as_ref());
                    emulator.advance_in(
                        b"\x1b]8;;guide.markdown#intro\x07docs\x1b]8;;\x07\r\n",
                        "/docs".as_ref(),
                    );
                    emulator.advance_in(
                        b"\x1b]8;;file:///tmp/a%20b.html?x=1#here\x07html\x1b]8;;\x07",
                        "/later".as_ref(),
                    );
                    view.screen = Some(Arc::new(tuty_session::Frame::from(
                        emulator.screen(0, Status::Running),
                    )));
                    view.embedded = true;
                    view.bounds = Bounds::new(point(px(0.), px(0.)), size(px(800.), px(600.)));
                    for (col, row) in [(19., 0.), (1., 1.), (1., 2.)] {
                        let mut down = MouseDownEvent {
                            button: MouseButton::Left,
                            position: point(
                                view.cell_width * col + px(1.),
                                view.cell_height * row + px(1.),
                            ),
                            ..Default::default()
                        };
                        down.modifiers.platform = true;
                        view.mouse_down(&down, window, cx);
                    }
                })
                .unwrap()
        });
        let plain = rx.try_recv().unwrap();
        assert_eq!(plain.location.directory, Some("/original".into()));
        let mut absolute = plain;
        absolute.location.path = PathBuf::from("/original").join(&absolute.location.path);
        assert_eq!(
            absolute.browser_url().unwrap().as_str(),
            "file:///original/page.html?a=1&b=2#part"
        );
        let markdown = rx.try_recv().unwrap();
        assert!(markdown.is_markdown());
        assert_eq!(markdown.location.directory, Some("/docs".into()));
        let html = rx.try_recv().unwrap();
        assert_eq!(
            html.browser_url().unwrap().as_str(),
            "file:///tmp/a%20b.html?x=1#here"
        );
    }

    #[gpui_kit::test]
    fn click_focuses_without_leaving_a_selected_cell(cx: &mut TestAppContext) {
        use gpui_kit::{MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, point, px};

        let (handle, _, _) = terminal(cx);
        cx.update(|cx| {
            handle
                .update(cx, |view, window, cx| {
                    let origin = view.bounds.origin;
                    let down = MouseDownEvent {
                        button: MouseButton::Left,
                        position: origin,
                        ..Default::default()
                    };
                    let up = MouseUpEvent {
                        button: MouseButton::Left,
                        position: origin,
                        ..Default::default()
                    };
                    view.mouse_down(&down, window, cx);
                    view.mouse_up(&up, window, cx);
                    assert!(view.focus.is_focused(window));
                    assert_eq!(view.selection, None);

                    let end = origin + point(view.cell_width * 2. + px(1.), px(0.));
                    view.mouse_down(&down, window, cx);
                    view.mouse_move(
                        &MouseMoveEvent {
                            position: end,
                            pressed_button: Some(MouseButton::Left),
                            ..Default::default()
                        },
                        window,
                        cx,
                    );
                    view.mouse_up(
                        &MouseUpEvent {
                            position: end,
                            ..up.clone()
                        },
                        window,
                        cx,
                    );
                    assert_eq!(view.selection, Some((0, 2)));

                    view.mouse_down(&down, window, cx);
                    view.mouse_up(&up, window, cx);
                    assert_eq!(view.selection, None);
                })
                .unwrap();
        });
    }

    #[gpui_kit::test]
    fn multi_click_and_select_all_copy_the_highlighted_text(cx: &mut TestAppContext) {
        use gpui_kit::{MouseButton, MouseDownEvent, MouseUpEvent, point, px};

        let (handle, requests, _) = terminal(cx);
        cx.update(|cx| {
            handle
                .update(cx, |view, window, cx| {
                    let position = view.bounds.origin + point(view.cell_width + px(1.), px(0.));
                    for (click_count, range) in [(2, (0, 2)), (3, (0, 79))] {
                        view.mouse_down(
                            &MouseDownEvent {
                                button: MouseButton::Left,
                                position,
                                click_count,
                                ..Default::default()
                            },
                            window,
                            cx,
                        );
                        view.mouse_up(
                            &MouseUpEvent {
                                button: MouseButton::Left,
                                position,
                                click_count,
                                ..Default::default()
                            },
                            window,
                            cx,
                        );
                        assert_eq!(view.selection, Some(range));
                        view.copy(&Copy, window, cx);
                        assert_eq!(
                            cx.read_from_clipboard()
                                .and_then(|item| item.text())
                                .as_deref(),
                            Some("界e\u{301}")
                        );
                    }
                    view.select_screen(&SelectScreen, window, cx);
                    assert_eq!(view.selection, Some((0, 83)));
                    view.copy(&Copy, window, cx);
                    assert_eq!(
                        cx.read_from_clipboard()
                            .and_then(|item| item.text())
                            .as_deref(),
                        Some("界e\u{301}\nnext")
                    );
                    let mut changed = view.screen.as_deref().unwrap().clone();
                    changed.cells[0].text = "中".into();
                    view.apply(
                        Updates {
                            screen: Some(Arc::new(changed)),
                            ..Updates::default()
                        },
                        cx,
                    );
                    assert!(view.selection.is_none());
                    assert!(view.selection_screen.is_none());
                    assert!(matches!(
                        next_text_input(&requests),
                        Err(TryRecvError::Empty)
                    ));
                })
                .unwrap()
        });
    }

    #[gpui_kit::test]
    fn image_paste_precedes_enter_and_keeps_original_session(cx: &mut TestAppContext) {
        let (handle, requests, id) = terminal(cx);
        cx.write_to_clipboard(ClipboardItem::new_image(&gpui_kit::Image::from_bytes(
            gpui_kit::ImageFormat::Png,
            vec![1, 2, 3],
        )));
        cx.update(|cx| {
            handle
                .update(cx, |view, window, cx| {
                    requests.try_iter().for_each(drop);
                    view.paste(&Paste, window, cx);
                    view.send_input(Input::Text("\r".into()), cx);
                    view.bound = Some(SessionId::new());
                    let Ok(Command::PasteImage {
                        id: target, image, ..
                    }) = requests.try_recv()
                    else {
                        panic!("expected image before Enter");
                    };
                    assert_eq!(target, id);
                    assert_eq!(image.bytes, [1, 2, 3]);
                    assert!(matches!(
                        requests.try_recv(),
                        Ok(Command::Request(Request::Input {
                            id: target, input: Input::Text(text)
                        })) if target == id && text == "\r"
                    ));
                })
                .unwrap()
        });
    }

    #[gpui_kit::test]
    fn native_image_paste_ignores_exited_session(cx: &mut TestAppContext) {
        let (handle, requests, _) = terminal(cx);
        cx.update(|cx| {
            handle
                .update(cx, |view, window, cx| {
                    requests.try_iter().for_each(drop);
                    Arc::make_mut(view.screen.as_mut().unwrap()).status =
                        Status::Exited { code: 0 };
                    EntityInputHandler::paste(
                        view,
                        ClipboardItem::new_image(&gpui_kit::Image::empty()),
                        window,
                        cx,
                    );
                    assert!(matches!(requests.try_recv(), Err(TryRecvError::Empty)));
                })
                .unwrap()
        });
    }

    #[gpui_kit::test]
    fn clipboard_round_trip_preserves_selected_terminal_text(cx: &mut TestAppContext) {
        let (handle, requests, id) = terminal(cx);
        cx.write_to_clipboard(ClipboardItem::new_string("sentinel".into()));
        cx.update(|cx| {
            handle
                .update(cx, |view, window, cx| {
                    view.selection = Some((0, 83));
                    view.selection_screen = view.screen.clone();
                    view.copy(&Copy, window, cx);
                    assert_eq!(
                        cx.read_from_clipboard()
                            .and_then(|item| item.text())
                            .as_deref(),
                        Some("界e\u{301}\nnext")
                    );
                    view.paste(&Paste, window, cx);
                    assert!(
                        matches!(next_text_input(&requests), Ok(Command::Request(Request::Input {
                id: target, input: Input::Paste(text),
            })) if target == id && text == "界e\u{301}\nnext")
                    );
                })
                .unwrap()
        });
    }
}
