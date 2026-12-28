//! Terminal view and interaction. The only terminal state here is a projection.
pub(super) mod colors;
mod input;
pub(super) use input::bind_input;
mod find;
mod links;
pub(crate) mod paste;
mod selection;
use crate::settings::{self, Cursor};
use crate::{
    CloseWindow, Copy, NewSession, Paste, Reconnect, SelectScreen, Terminate,
    connection::{Command, Connection, Updates},
};
use gpui_kit::{
    assets::IconName,
    component::menu::{ContextMenuExt, PopupMenu, PopupMenuItem},
};
use gpui_kit::{
    component::{
        ActiveTheme, Disableable, Sizable,
        button::{Button, ButtonVariants},
    },
    prelude::FluentBuilder,
    *,
};
use std::{collections::HashMap, ops::Range, path::PathBuf, sync::Arc, time::Duration};
use tuty_protocol::{
    ColorSources, CursorShape, Input, Key, Request, Rgb, SessionId, SessionInfo, Size, Status,
    TerminalPalette,
};

use tuty_session::Frame as Screen;
pub(super) enum PaneEvent {
    Activated,
    Typed,
    Open(tuty_editor::FileLink),
    StateChanged,
}
impl EventEmitter<PaneEvent> for TerminalView {}

pub(super) struct TerminalView {
    find: Option<find::Panel>,
    connection: Connection,
    pub(crate) separate_window: bool,
    embedded: bool,
    bound: Option<SessionId>,
    polling: Option<Task<()>>,
    focus: FocusHandle,
    screen: Option<Arc<Screen>>,
    sessions: Vec<SessionInfo>,
    active: Option<SessionInfo>,
    connected: bool,
    message: String,
    bounds: Bounds<Pixels>,
    cell_width: Pixels,
    cell_height: Pixels,
    last_size: Option<Size>,
    hold_geometry: bool,
    selection: Option<(usize, usize)>,
    selection_anchor: Option<selection::Anchor>,
    right_pressed: bool,
    left_pressed: bool,
    snapshot_ready: bool,
    blink_active: bool,
    selection_screen: Option<Arc<Screen>>,
    scroll_offset: usize,
    scroll_remainder: f32,
    composition: String,
    marked: Option<Range<usize>>,
    composition_selection: Range<usize>,
    blink_since: std::time::Instant,
    blink_hidden: bool,
    font: Option<(SharedString, Pixels, u16)>,
    palette: Option<TerminalPalette>,
    shapes: HashMap<(String, u32, bool, bool, bool), ShapedLine>,
}
#[derive(Default)]
pub(crate) struct Zoom(HashMap<WindowId, i16>);
impl Global for Zoom {}
impl TerminalView {
    pub(crate) fn terminal_action(
        &mut self,
        action: crate::workspace::Builtin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::workspace::Builtin::*;
        if matches!(action, FindTerminal | FindNext | FindPrevious) {
            self.find_action(action, window, cx);
            return;
        }
        if action == ClearOutput {
            self.find = None;
            if self
                .screen
                .as_ref()
                .is_some_and(|s| !s.modes.alternate_screen)
                && let Some(id) = self.active.as_ref().map(|s| s.id)
            {
                self.clear_selection();
                self.scroll(0, cx);
                self.command(Command::Clear(id), cx);
            }
            return;
        }
        let base = settings::current(cx).terminal.terminal_size as i16;
        let zoom = cx
            .global_mut::<Zoom>()
            .0
            .entry(window.window_handle().window_id())
            .or_default();
        let size = (base + *zoom).clamp(10, 32);
        *zoom = match action {
            LargerFont => (size + 1).min(32) - base,
            SmallerFont => (size - 1).max(10) - base,
            _ => 0,
        };
        window.refresh();
    }
    pub fn new(
        path: PathBuf,
        id: Option<SessionId>,
        cwd: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let palette = settings::colors(cx).terminal_palette();
        let mut view = Self::build(
            Connection::start(
                path,
                id,
                cwd,
                palette,
                cx.global::<crate::Terminals>().0.clone(),
            ),
            None,
            window,
            cx,
        );
        view.palette = Some(palette);
        view
    }

    #[cfg(test)]
    fn with_connection(
        connection: Connection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(connection, None, window, cx)
    }

    pub fn pane(path: PathBuf, id: SessionId, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let palette = settings::colors(cx).terminal_palette();
        let mut view = Self::build(
            Connection::start(
                path,
                Some(id),
                PathBuf::new(),
                palette,
                cx.global::<crate::Terminals>().0.clone(),
            ),
            Some(id),
            window,
            cx,
        );
        view.palette = Some(palette);
        view
    }

    fn build(
        connection: Connection,
        bound: Option<SessionId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let embedded = bound.is_some();
        let focus = cx.focus_handle();
        if !embedded {
            focus.focus(window, cx);
        }
        cx.observe_window_activation(window, |_, _, cx| cx.notify())
            .detach();
        cx.on_focus_in(&focus, window, |view, _, cx| {
            view.send_input(Input::Focus(true), cx)
        })
        .detach();
        cx.on_focus_out(&focus, window, |view, _, _, cx| {
            view.send_input(Input::Focus(false), cx)
        })
        .detach();
        let mut view = Self {
            connection,
            separate_window: !embedded,
            embedded,
            bound,
            polling: None,
            focus,
            find: None,
            screen: None,
            sessions: Vec::new(),
            active: None,
            connected: false,
            message: "Connecting…".into(),
            bounds: Bounds::default(),
            cell_width: px(8.5),
            cell_height: px(20.),
            last_size: None,
            hold_geometry: false,
            selection: None,
            selection_anchor: None,
            right_pressed: false,
            left_pressed: false,
            snapshot_ready: false,
            blink_active: false,
            selection_screen: None,
            scroll_offset: 0,
            scroll_remainder: 0.,
            composition: String::new(),
            marked: None,
            composition_selection: 0..0,
            blink_since: std::time::Instant::now(),
            blink_hidden: false,
            font: None,
            palette: None,
            shapes: HashMap::new(),
        };
        view.poll(cx);
        view
    }

    fn poll(&mut self, cx: &mut Context<Self>) {
        let updates = self.connection.updates.clone();
        let wake = self.connection.wake.clone();
        self.polling = Some(cx.spawn(async move |view, cx| {
            loop {
                let timer = cx.background_executor().timer(Duration::from_millis(550));
                tokio::select! {
                    _ = wake.notified() => {},
                    _ = timer => {},
                }
                let next = std::mem::take(&mut *updates.lock().unwrap_or_else(|e| e.into_inner()));
                if view.update(cx, |view, cx| view.apply(next, cx)).is_err() {
                    break;
                }
            }
        }));
    }

    pub fn hold_geometry(&mut self, held: bool, cx: &mut Context<Self>) {
        if self.hold_geometry != held {
            self.hold_geometry = held;
            cx.notify();
        }
    }

    pub fn visibility(&mut self, visible: bool, cx: &mut Context<Self>) {
        if visible {
            self.command(Command::Visibility(true), cx);
            self.poll(cx);
        } else {
            self.send_input(Input::Focus(false), cx);
            self.connected = false;
            self.snapshot_ready = false;
            self.polling = None;
            self.command(Command::Visibility(false), cx);
        }
    }

    fn new_session(&mut self, cx: &mut Context<Self>) {
        crate::workspace::Builtin::NewTab.record(cx);
        self.command(Command::New, cx);
    }

    fn terminate(&mut self, id: SessionId, window: &mut Window, cx: &mut Context<Self>) {
        crate::workspace::Builtin::Terminate.record(cx);
        let run = move |view: &mut Self, cx: &mut Context<Self>| {
            view.command(Command::Request(Request::Terminate { id }), cx)
        };
        settings::confirm_terminate(window, cx, run);
    }
    pub fn reconnect(&mut self, cx: &mut Context<Self>) {
        self.command(Command::Reconnect, cx);
    }

    fn reconnect_from_ui(&mut self, cx: &mut Context<Self>) {
        crate::workspace::Builtin::Reconnect.record(cx);
        self.reconnect(cx);
    }

    // A user picking a pane is distinct from the host restoring keyboard focus
    // after a menu, dialog or window activation.
    fn activate(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.embedded && !self.focus.is_focused(window) {
            cx.emit(PaneEvent::Activated);
        }
        self.focus.focus(window, cx);
    }

    // Detaching a hidden pane is normal. Its cached frame uses the same
    // geometry while reattaching. Only an actual error needs reconnect UI.
    fn connection_failed(&self) -> bool {
        !self.connected && !self.message.is_empty() && self.message != "Connecting…"
    }

    pub(super) fn running(&self) -> bool {
        self.connected && self.snapshot_ready && !self.exited()
    }

    fn final_status(&self) -> Option<&Status> {
        self.active
            .as_ref()
            .map(|session| &session.status)
            .filter(|status| **status != Status::Running)
            .or_else(|| {
                self.screen
                    .as_ref()
                    .map(|screen| &screen.status)
                    .filter(|status| **status != Status::Running)
            })
    }

    pub fn exited(&self) -> bool {
        self.final_status().is_some()
    }

    pub(super) fn title(&self) -> Option<&str> {
        self.screen
            .as_ref()
            .map(|s| s.title.as_str())
            .filter(|s| !s.is_empty())
    }
    fn apply(&mut self, mut updates: Updates, cx: &mut Context<Self>) {
        let mut changed = false;
        if self.blink_active
            && self.connected
            && self.blink_since.elapsed() >= Duration::from_millis(550)
        {
            self.blink_since = std::time::Instant::now();
            self.blink_hidden = !self.blink_hidden;
            changed = true;
        }
        if let Some(sessions) = updates.sessions {
            self.sessions = sessions;
            changed = true;
        }
        if let Some(active) = updates.active {
            if active.status != Status::Running {
                cx.emit(PaneEvent::StateChanged);
            }
            self.snapshot_ready = false;
            self.right_pressed = false;
            self.left_pressed = false;
            if self.active.as_ref().map(|session| session.id) != Some(active.id) {
                self.find = None;
                self.screen = None;
                self.scroll_offset = 0;
                self.clear_selection();
            }
            self.active = Some(active);
            self.last_size = None;
            changed = true;
        }
        if let Some(screen) = updates.screen.take() {
            // The frame may predate a later wheel event or a jump to the bottom
            // on typing. Only a smaller history can invalidate the desired offset.
            let limit = if screen.modes.alternate_screen {
                0
            } else {
                screen.history_lines
            };
            if self.scroll_offset > limit {
                self.scroll_offset = limit;
                self.command(Command::Scroll(limit), cx);
            }
            if !self.snapshot_ready
                || self
                    .screen
                    .as_ref()
                    .is_none_or(|old| old.title != screen.title || old.status != screen.status)
                || !self.connected
            {
                cx.emit(PaneEvent::StateChanged);
            }
            // The first snapshot on reattach reports the real PTY size.
            // Avoid an unnecessary resize when it still matches this pane.
            if !self.snapshot_ready {
                self.last_size = Some(screen.size.clone());
            }
            self.snapshot_ready = true;
            let refresh = self.find.is_some()
                && self
                    .screen
                    .as_ref()
                    .is_none_or(|old| old.revision != screen.revision);
            self.screen = Some(screen);
            if refresh {
                self.refresh_search(cx);
            }
            self.update_selection();
            changed = true;
        }
        if let Some(connected) = updates.connected {
            if self.connected != connected {
                cx.emit(PaneEvent::StateChanged);
            }
            self.connected = connected;
            if !connected {
                self.snapshot_ready = false;
            }
            changed = true;
        }
        if let Some(message) = updates.message {
            self.message = message;
            changed = true;
        }
        if changed {
            cx.notify();
        }
    }
    fn command(&mut self, command: Command, cx: &mut Context<Self>) {
        if let Err(error) = self.connection.send(command) {
            self.message = error.to_string();
            cx.notify();
        }
    }
    fn send_input(&mut self, input: Input, cx: &mut Context<Self>) {
        if input.byte_len() > tuty_protocol::MAX_INPUT {
            self.message = format!(
                "Input exceeds the {} KiB limit",
                tuty_protocol::MAX_INPUT / 1024
            );
            cx.notify();
            return;
        }
        let reset_scroll = !matches!(input, Input::Focus(_) | Input::Mouse { .. });
        self.queue_input(
            reset_scroll,
            |id| Command::Request(Request::Input { id, input }),
            cx,
        );
    }

    fn queue_input(
        &mut self,
        reset_scroll: bool,
        command: impl FnOnce(SessionId) -> Command,
        cx: &mut Context<Self>,
    ) {
        if self.exited() || (!self.connected && self.bound.is_none()) {
            return;
        }
        if let Some(id) = self.bound.or_else(|| self.active.as_ref().map(|s| s.id)) {
            if reset_scroll {
                if self.embedded {
                    cx.emit(PaneEvent::Typed);
                }
                self.clear_selection();
                if self.scroll_offset != 0 {
                    self.scroll_offset = 0;
                    self.command(Command::Scroll(0), cx);
                }
            }
            self.command(command(id), cx);
        }
    }
    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if let (Some(range), Some(screen)) = (self.selection, &self.selection_screen) {
            cx.write_to_clipboard(ClipboardItem::new_string(selection::text(screen, range)));
        }
    }
    fn paste(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(item) = cx.read_from_clipboard() {
            self.paste_item(item, paste::Kind::Normal, cx);
        }
    }
    fn select_screen(&mut self, _: &SelectScreen, _: &mut Window, cx: &mut Context<Self>) {
        self.clear_selection();
        if let Some(screen) = self.visible_screen().cloned()
            && let Some(range) = selection::screen_text(&screen)
        {
            self.selection = Some(range);
            self.selection_screen = Some(screen);
        }
        cx.notify();
    }

    pub(super) fn edit_menu(menu: PopupMenu, entity: &Entity<Self>, cx: &App) -> PopupMenu {
        let view = entity.read(cx);
        let id = view.active.as_ref().map(|session| session.id);
        let item = |name: &'static str,
                    icon: IconName,
                    action: Box<dyn Action>,
                    enabled: bool,
                    run: fn(&mut Self, &mut Window, &mut Context<Self>)| {
            let weak = entity.downgrade();
            PopupMenuItem::new(name)
                .icon(icon)
                .disabled(!enabled)
                .action(action)
                .on_click(move |_, w, cx| {
                    let _ = weak.update(cx, |view, cx| {
                        if view.active.as_ref().map(|session| session.id) == id {
                            run(view, w, cx);
                        }
                    });
                })
        };
        let menu = menu
            .item(item(
                "Copy",
                IconName::Copy,
                Box::new(Copy),
                view.selection.is_some(),
                |v, w, cx| v.copy(&Copy, w, cx),
            ))
            .item(item(
                "Paste",
                IconName::Clipboard,
                Box::new(Paste),
                view.running(),
                |v, w, cx| {
                    if v.running() {
                        v.activate(w, cx);
                        v.paste(&Paste, w, cx);
                    }
                },
            ))
            .item(item(
                "Select Visible Text",
                IconName::ScanText,
                Box::new(SelectScreen),
                view.screen.is_some(),
                |v, w, cx| {
                    v.activate(w, cx);
                    v.select_screen(&SelectScreen, w, cx);
                },
            ));
        if view.scroll_offset == 0 {
            return menu;
        }
        let weak = entity.downgrade();
        menu.item(
            PopupMenuItem::new("Scroll to Bottom")
                .icon(IconName::ArrowDownToLine)
                .on_click(move |_, _, cx| {
                    let _ = weak.update(cx, |view, cx| view.scroll(0, cx));
                }),
        )
    }
    fn key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !self.composition.is_empty() {
            return;
        }
        let k = &event.keystroke;
        if k.modifiers.platform {
            if k.key == "backspace"
                && !k.modifiers.shift
                && !k.modifiers.alt
                && !k.modifiers.control
                && !k.modifiers.function
            {
                self.send_input(
                    Input::Key(Key {
                        name: "u".into(),
                        control: true,
                        alt: false,
                        shift: false,
                    }),
                    cx,
                );
                cx.stop_propagation();
            }
            return;
        }
        if k.modifiers.shift && matches!(k.key.as_str(), "pageup" | "pagedown") {
            let rows = self
                .screen
                .as_ref()
                .map_or(24, |s| usize::from(s.size.rows));
            let next = if k.key == "pageup" {
                self.scroll_offset.saturating_add(rows)
            } else {
                self.scroll_offset.saturating_sub(rows)
            };
            self.scroll(next, cx);
            cx.stop_propagation();
            return;
        }
        let special = matches!(
            k.key.as_str(),
            "enter"
                | "backspace"
                | "tab"
                | "escape"
                | "up"
                | "down"
                | "left"
                | "right"
                | "home"
                | "end"
                | "pageup"
                | "pagedown"
                | "delete"
                | "insert"
                | "f1"
                | "f2"
                | "f3"
                | "f4"
                | "f5"
                | "f6"
                | "f7"
                | "f8"
                | "f9"
                | "f10"
                | "f11"
                | "f12"
        );
        if special || k.modifiers.control {
            self.send_input(
                Input::Key(Key {
                    name: k.key.clone(),
                    control: k.modifiers.control,
                    alt: k.modifiers.alt,
                    shift: k.modifiers.shift,
                }),
                cx,
            );
            cx.stop_propagation();
        }
    }
    fn update_selection(&mut self) {
        // A drag is painted against its original snapshot until mouse-up.
        if self.selection_anchor.is_some() {
            return;
        }
        if let (Some(range), Some(old), Some(current)) = (
            self.selection,
            &self.selection_screen,
            self.visible_screen().cloned(),
        ) && !Arc::ptr_eq(old, &current)
        {
            self.selection = selection::reproject(range, old, &current);
            self.selection_screen = self.selection.map(|_| current);
        }
    }

    fn clear_selection(&mut self) {
        self.selection_anchor = None;
        self.selection = None;
        self.selection_screen = None;
    }

    fn scroll(&mut self, value: usize, cx: &mut Context<Self>) {
        let history = self.screen.as_ref().map_or(0, |s| s.history_lines);
        self.scroll_offset = value.min(history);
        self.clear_selection();
        self.command(Command::Scroll(self.scroll_offset), cx);
        cx.notify();
    }
    fn position(&self, point: Point<Pixels>) -> (usize, usize) {
        let size = self.screen.as_ref().map(|screen| &screen.size);
        let (columns, rows) = size.map_or((80, 24), |size| {
            (usize::from(size.columns), usize::from(size.rows))
        });
        self.cell_position(point, columns, rows)
    }

    fn cell_position(&self, point: Point<Pixels>, columns: usize, rows: usize) -> (usize, usize) {
        let col = ((point.x - self.bounds.left()) / self.cell_width)
            .floor()
            .max(0.) as usize;
        let row = ((point.y - self.bounds.top()) / self.cell_height)
            .floor()
            .max(0.) as usize;
        (col.min(columns - 1), row.min(rows - 1))
    }
    fn mouse(
        &mut self,
        position: Point<Pixels>,
        button: u8,
        release: bool,
        modifiers: Modifiers,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.running() && !modifiers.shift && self.screen.as_ref().is_some_and(|s| s.modes.mouse)
        {
            let (column, row) = self.position(position);
            self.send_input(
                Input::Mouse {
                    column,
                    row,
                    button,
                    release,
                    shift: modifiers.shift,
                    alt: modifiers.alt,
                    control: modifiers.control,
                },
                cx,
            );
            true
        } else {
            false
        }
    }
    fn right_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // The menu must capture the previously focused pane. Only a click
        // that actually sends input should change the terminal focus.
        window.prevent_default();
        let reporting =
            !event.modifiers.shift && self.screen.as_ref().is_some_and(|s| s.modes.mouse);
        if !self.running() || (!reporting && !settings::current(cx).general.right_click_paste) {
            return;
        }
        cx.stop_propagation();
        self.activate(window, cx);
        self.right_pressed = self.mouse(event.position, 2, false, event.modifiers, cx);
        if !self.right_pressed && settings::current(cx).general.right_click_paste {
            if event.modifiers.shift {
                self.paste(&Paste, window, cx);
            } else if let Some(item) = cx.read_from_clipboard() {
                let (column, row) = self.position(event.position);
                self.paste_item(
                    item,
                    paste::Kind::RightClick {
                        column,
                        row,
                        alt: event.modifiers.alt,
                        control: event.modifiers.control,
                    },
                    cx,
                );
            }
        }
    }
    fn right_up(&mut self, event: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.right_pressed) {
            let mut modifiers = event.modifiers;
            modifiers.shift = false;
            self.mouse(event.position, 2, true, modifiers, cx);
        }
    }
    fn link_at(&self, point: Point<Pixels>) -> Option<links::Hit> {
        let screen = self.visible_screen()?;
        if !self.bounds.contains(&point) {
            return None;
        }
        let (col, row) = self.position(point);
        let hit = links::at(screen, row * usize::from(screen.size.columns) + col)?;
        (self.embedded || matches!(hit.1, tuty_editor::Link::Web(_))).then_some(hit)
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.modifiers.platform
            && let Some((_, target)) = self.link_at(event.position)
        {
            window.prevent_default();
            cx.stop_propagation();
            match target {
                tuty_editor::Link::Web(url) => cx.open_url(&url),
                tuty_editor::Link::File(location) => cx.emit(PaneEvent::Open(location)),
            }
            return;
        }
        self.activate(window, cx);
        self.clear_selection();
        self.left_pressed = self.mouse(event.position, 0, false, event.modifiers, cx);
        if !self.left_pressed
            && let Some(screen) = self.visible_screen().cloned()
        {
            let (col, row) = self.position(event.position);
            let index = row * usize::from(screen.size.columns) + col;
            let anchor = selection::Anchor::new(&screen, index, event.click_count);
            self.selection = anchor.extend(&screen, index);
            self.selection_anchor = Some(anchor);
            self.selection_screen = Some(screen);
        }
        cx.notify();
    }
    fn mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.modifiers.platform {
            cx.notify();
        }
        if let (Some(anchor), Some(screen)) = (&self.selection_anchor, &self.selection_screen)
            && event.pressed_button == Some(MouseButton::Left)
        {
            let columns = usize::from(screen.size.columns);
            let (col, row) =
                self.cell_position(event.position, columns, usize::from(screen.size.rows));
            let end = row * columns + col;
            let selection = anchor.extend(screen, end);
            if self.selection != selection {
                self.selection = selection;
                cx.notify();
            }
        } else if let Some(button) = event.pressed_button {
            let code = match button {
                MouseButton::Left if self.left_pressed => 32,
                MouseButton::Middle => 33,
                MouseButton::Right if self.right_pressed => 34,

                _ => return,
            };
            self.mouse(event.position, code, false, event.modifiers, cx);
        }
    }
    fn mouse_up(&mut self, event: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.left_pressed) {
            let mut modifiers = event.modifiers;
            modifiers.shift = false;
            self.mouse(event.position, 0, true, modifiers, cx);
        }
        if self.selection_anchor.take().is_some() {
            if self.selection.is_none() {
                self.selection_screen = None;
            } else {
                self.update_selection();
            }
            cx.notify();
        }
    }
    fn wheel(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let mouse = self.running()
            && self.screen.as_ref().is_some_and(|s| s.modes.mouse)
            && !event.modifiers.shift;
        let speed = if mouse {
            1.
        } else {
            f32::from(settings::current(cx).general.scroll_speed)
        };
        self.scroll_remainder +=
            speed * (event.delta.pixel_delta(self.cell_height).y / self.cell_height);
        let lines = self.scroll_remainder.trunc() as i32;
        if lines == 0 {
            return;
        }
        self.scroll_remainder -= lines as f32;
        if mouse {
            let (column, row) = self.position(event.position);
            let input = Input::Mouse {
                column,
                row,
                button: if lines > 0 { 64 } else { 65 },
                release: false,
                shift: false,
                alt: event.modifiers.alt,
                control: event.modifiers.control,
            };
            self.queue_input(
                false,
                |id| Command::Wheel(id, input, lines.unsigned_abs().min(20) as u16),
                cx,
            );
        } else {
            let next = if lines > 0 {
                self.scroll_offset.saturating_add(lines as usize)
            } else {
                self.scroll_offset
                    .saturating_sub(lines.unsigned_abs() as usize)
            };
            self.scroll(next, cx);
        }
    }
    fn paint(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        self.bounds = bounds;
        let theme = cx.theme();
        let family = theme.mono_font_family.clone();
        let shift = cx
            .try_global::<Zoom>()
            .and_then(|z| z.0.get(&window.window_handle().window_id()))
            .copied()
            .unwrap_or(0);
        let font_size = (theme.mono_font_size + px(f32::from(shift))).clamp(px(10.), px(32.));
        let prefs = settings::current(cx).terminal.clone();
        let palette = settings::colors(cx).terminal_palette();
        if self.palette != Some(palette) && self.connection.send(Command::Palette(palette)).is_ok()
        {
            self.palette = Some(palette);
        }
        if self.font.as_ref() != Some(&(family.clone(), font_size, prefs.line_height)) {
            let text = window.text_system();
            let measure = text.shape_line(
                "M".into(),
                font_size,
                &[run("M", &family, Rgb(0, 0, 0), false, false)],
                None,
            );
            let font_id = text.resolve_font(&font(family.clone()));
            self.cell_width = measure.width.max(px(1.));
            self.cell_height = (font_size * (f32::from(prefs.line_height) / 100.))
                .max(text.ascent(font_id, font_size) + text.descent(font_id, font_size))
                .ceil();
            self.shapes.clear();
            self.font = Some((family.clone(), font_size, prefs.line_height));
        }
        let geometry = Size {
            columns: ((bounds.size.width / self.cell_width).floor() as u16)
                .clamp(Size::MIN_COLUMNS, Size::MAX_COLUMNS),
            rows: ((bounds.size.height / self.cell_height).floor() as u16).clamp(1, Size::MAX_ROWS),
            cell_width: f32::from(self.cell_width).round() as u16,
            cell_height: f32::from(self.cell_height) as u16,
        };
        if !self.hold_geometry
            && self.running()
            && self.active.is_some()
            && self.last_size.as_ref() != Some(&geometry)
        {
            self.last_size = Some(geometry.clone());
            let id = self.active.as_ref().unwrap().id;
            self.command(Command::Request(Request::Resize { id, size: geometry }), cx);
        }
        window.handle_input(
            &self.focus,
            ElementInputHandler::new(bounds, cx.entity()),
            cx,
        );
        let screen = if self.selection_anchor.is_some() {
            self.selection_screen
                .clone()
                .or_else(|| self.visible_screen().cloned())
        } else {
            self.visible_screen().cloned()
        };
        self.blink_active = prefs.blink
            && window.is_window_active()
            && self.running()
            && self.focus.is_focused(window)
            && screen.as_ref().is_some_and(|s| s.cursor.visible);
        let Some(screen) = screen else { return };
        let hovered = window
            .modifiers()
            .platform
            .then(|| self.link_at(window.mouse_position()))
            .flatten()
            .map(|(range, _)| range);
        let colors = settings::colors(cx).clone();
        if self.shapes.len() > 4096 {
            self.shapes.clear();
        }
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            let columns = usize::from(screen.size.columns);
            // Paint backgrounds first so a neighboring cell cannot erase a wide glyph.
            let sources = ColorSources::decode(&screen.color_sources)
                .chain(std::iter::repeat(ColorSources::default()));
            let mut cells = screen
                .cells
                .iter()
                .zip(sources)
                .enumerate()
                .map(|(index, (cell, source))| {
                    let selected = self
                        .selection
                        .is_some_and(|(a, b)| index >= a.min(b) && index <= a.max(b));
                    (
                        index,
                        colors.resolve(source.background, cell.background, false),
                        selected,
                    )
                })
                .peekable();
            while let Some((index, background, selected)) = cells.next() {
                let x = bounds.left() + self.cell_width * (index % columns) as f32;
                let y = bounds.top() + self.cell_height * (index / columns) as f32;
                if y >= bounds.bottom() {
                    break;
                }
                let mut length = 1;
                while cells
                    .next_if(|(next, bg, sel)| {
                        !next.is_multiple_of(columns) && *bg == background && *sel == selected
                    })
                    .is_some()
                {
                    length += 1;
                }
                let rect = Bounds::new(
                    point(x, y),
                    size(self.cell_width * length as f32, self.cell_height),
                );
                window.paint_quad(fill(rect, color(background)));
                if selected {
                    window.paint_quad(fill(rect, colors.selection));
                }
            }
            if let Some(hits) = self
                .find
                .as_ref()
                .and_then(|f| f.hits.as_ref())
                .filter(|h| h.revision == screen.revision && h.offset == screen.scroll_offset)
            {
                for &(start, end, current) in &hits.spans {
                    for row in start / columns..=end / columns {
                        let left = start.max(row * columns) - row * columns;
                        let right = (end + 1).min((row + 1) * columns) - row * columns;
                        let rect = Bounds::new(
                            point(
                                bounds.left() + self.cell_width * left as f32,
                                bounds.top() + self.cell_height * row as f32,
                            ),
                            size(self.cell_width * (right - left) as f32, self.cell_height),
                        );
                        window.paint_quad(fill(
                            rect,
                            rgba(if current { 0xf39b32bd } else { 0xdbbf4055 }),
                        ));
                    }
                }
            }
            let sources = ColorSources::decode(&screen.color_sources)
                .chain(std::iter::repeat(ColorSources::default()));
            for (index, (cell, source)) in screen.cells.iter().zip(sources).enumerate() {
                let x = bounds.left() + self.cell_width * (index % columns) as f32;
                let y = bounds.top() + self.cell_height * (index / columns) as f32;
                if y >= bounds.bottom() {
                    break;
                }
                let foreground =
                    colors.resolve(source.foreground, cell.foreground, source.dim_foreground);
                if !cell.spacer && cell.text != " " && !cell.text.is_empty() {
                    let extra = icon_overhang(
                        &cell.text,
                        index % columns,
                        columns,
                        screen.cells.get(index + 1).map(|c| c.text.as_str()),
                    );
                    let key = (
                        cell.text.clone(),
                        rgb_number(foreground),
                        cell.bold,
                        cell.italic,
                        extra,
                    );
                    let line = self.shapes.entry(key).or_insert_with(|| {
                        let mut glyph =
                            run(&cell.text, &family, foreground, cell.bold, cell.italic);
                        // Keep the user's text face and cell metrics. Core Text
                        // only needs an explicit fallback for private-use icons.
                        if private_glyph(&cell.text) {
                            glyph.font.fallbacks = settings::symbol_fallback(cx);
                        }
                        let shape = |size| {
                            window.text_system().shape_line(
                                cell.text.clone().into(),
                                size,
                                std::slice::from_ref(&glyph),
                                None,
                            )
                        };
                        let line = shape(font_size);
                        // Nerd Font glyph ink can exceed its one-column advance.
                        // Preserve the full height of Powerline separators.
                        if private_glyph(&cell.text)
                            && !cell.wide
                            && !extra
                            && let Some(ch) = cell.text.chars().next()
                            && !matches!(ch, '\u{e0b0}'..='\u{e0d7}')
                            && let Some(run) = line.runs.first()
                            && let Ok(ink) =
                                cx.text_system()
                                    .typographic_bounds(run.font_id, font_size, ch)
                            && ink.right() > self.cell_width + px(0.25)
                        {
                            shape(font_size * ((self.cell_width - px(0.5)) / ink.right()))
                        } else {
                            line
                        }
                    });
                    if let Err(error) = line.paint(
                        point(x, y),
                        self.cell_height,
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                    ) {
                        self.message = format!("Text rendering failed: {error}");
                    }
                }
                let width = if cell.wide {
                    self.cell_width * 2.
                } else {
                    self.cell_width
                };
                let link = hovered
                    .as_ref()
                    .is_some_and(|spans| spans.iter().any(|span| span.contains(&index)));
                if cell.underline || link {
                    window.paint_quad(fill(
                        Bounds::new(point(x, y + self.cell_height - px(2.)), size(width, px(1.))),
                        if link {
                            colors.link_underline
                        } else {
                            color(foreground)
                        },
                    ));
                }
                if cell.strike {
                    window.paint_quad(fill(
                        Bounds::new(point(x, y + self.cell_height * 0.55), size(width, px(1.))),
                        color(foreground),
                    ));
                }
            }
            if screen.cursor.visible
                && (self.running()
                    || (self.embedded && !self.connection_failed() && !self.exited()))
                && self.focus.is_focused(window)
            {
                let cursor = &screen.cursor;
                let x = bounds.left() + self.cell_width * cursor.column as f32;
                let y = bounds.top() + self.cell_height * cursor.row as f32;
                if !(self.blink_active && self.blink_hidden) {
                    let shape = match prefs.cursor {
                        Cursor::Default => cursor.shape,
                        Cursor::Block => CursorShape::Block,
                        Cursor::Beam => CursorShape::Beam,
                        Cursor::Underline => CursorShape::Underline,
                    };
                    let rect = match shape {
                        CursorShape::Beam => {
                            Bounds::new(point(x, y), size(px(2.), self.cell_height))
                        }
                        CursorShape::Underline => Bounds::new(
                            point(x, y + self.cell_height - px(2.)),
                            size(self.cell_width, px(2.)),
                        ),
                        CursorShape::Block => {
                            Bounds::new(point(x, y), size(self.cell_width, self.cell_height))
                        }
                    };
                    let cursor_color = screen
                        .cursor_color
                        .map_or_else(|| color(colors.terminal_palette().cursor), color);
                    window.paint_quad(fill(rect, cursor_color.opacity(0.45)));
                }
                if !self.composition.is_empty() {
                    let text = self.composition.replace(['\n', '\r'], " ");
                    let line = window.text_system().shape_line(
                        text.clone().into(),
                        font_size,
                        &[run(
                            &text,
                            &family,
                            colors.resolve(
                                Some(tuty_protocol::PaletteColor::Foreground),
                                Rgb(0, 0, 0),
                                false,
                            ),
                            false,
                            false,
                        )],
                        None,
                    );
                    window.paint_quad(fill(
                        Bounds::new(point(x, y), size(line.width, self.cell_height)),
                        colors.composition,
                    ));
                    let _ = line.paint(
                        point(x, y),
                        self.cell_height,
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                    );
                    window.paint_quad(fill(
                        Bounds::new(
                            point(x, y + self.cell_height - px(1.)),
                            size(line.width, px(1.)),
                        ),
                        colors.foreground_hsla(),
                    ));
                }
            }
        });
        #[cfg(all(feature = "ui-driver", debug_assertions))]
        if std::env::var_os("TUTY_TEST_PAINT_TIMES").is_some() {
            // The test child advances its cursor once per received key.
            // No cell content or typed bytes leave the test window.
            if let Ok(now) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
                eprintln!(
                    "tuty-paint {} {} {} {}",
                    screen.size.columns,
                    screen.size.rows,
                    screen.cursor.column,
                    now.as_nanos()
                );
            }
        }
    }
}
impl TerminalView {
    pub(super) fn status(&self) -> String {
        if !self.connected {
            return if self.message == "Connecting…" {
                "Connecting…"
            } else {
                "Disconnected"
            }
            .into();
        }
        match self.final_status().unwrap_or(&Status::Running) {
            Status::Running if self.screen.is_none() => "Connected".into(),
            Status::Running => self.title().unwrap_or("Terminal").to_owned(),
            Status::Exited { code } => format!("Exited ({code})"),
            Status::Failed { message } => format!("Failed · {message}"),
        }
    }

    fn header(&self, window: &Window, cx: &Context<Self>) -> impl IntoElement + use<> {
        let compact =
            window.viewport_size().width < px(100.) + cx.theme().font_size * 23. || self.embedded;
        let status = self.status();
        let control = |id: &'static str, text: &'static str, icon: IconName| {
            Button::new(id)
                .small()
                .ghost()
                .accessibility_label(text)
                .icon(icon)
                .when(!compact, |button| button.label(text))
        };
        div()
            .flex()
            .items_center()
            .flex_shrink_0()
            .gap_1()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                crate::hint("connection-status", status.clone())
                    .test_support()
                    .role(Role::Status)
                    .aria_label("Session")
                    .aria_value(status.clone())
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .child(status),
            )
            .children((!self.embedded).then(|| {
                crate::hint("hint-new-session", "New Session  ⌘T").child(
                    control("new", "New session", IconName::Plus).on_click(cx.listener(
                        |view, _, window, cx| {
                            view.new_session(cx);
                            view.activate(window, cx);
                        },
                    )),
                )
            }))
            .child(
                crate::hint("hint-reconnect", "Reconnect to this session").child(
                    control("reconnect", "Reconnect", IconName::RefreshCw).on_click(cx.listener(
                        |view, _, window, cx| {
                            view.reconnect_from_ui(cx);
                            view.activate(window, cx);
                        },
                    )),
                ),
            )
            .children((!self.embedded).then(|| {
                let running = self.running();
                crate::hint(
                    "hint-terminate",
                    if running {
                        "Stop the running process"
                    } else {
                        "No running session"
                    },
                )
                .child(
                    control("terminate", "Terminate", IconName::CircleStop)
                        .disabled(!running)
                        .on_click(cx.listener(|view, _, window, cx| {
                            if let Some(id) = view.active.as_ref().map(|s| s.id) {
                                view.terminate(id, window, cx);
                            }
                        })),
                )
            }))
    }
}
impl Focusable for TerminalView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let entity = cx.entity();
        let colors = settings::colors(cx);
        let canvas_background = colors.background_hsla();
        let padding = settings::current(cx).terminal.padding;
        let details = self
            .active
            .as_ref()
            .map_or(String::new(), |s| format!("{} · PID {}", s.id, s.pid));
        let items = self.sessions.clone();
        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .when(self.selection.is_some(), |d| {
                d.on_action(cx.listener(Self::copy))
            })
            .when(self.running(), |d| d.on_action(cx.listener(Self::paste)))
            .on_action(cx.listener(Self::select_screen))
            .when(self.separate_window, |root| {
                crate::workspace::terminal_keys(root, cx)
            })
            .when(!self.embedded, |view| {
                view.on_action(|_: &CloseWindow, window, _| window.remove_window())
                    .on_action(cx.listener(|view, _: &NewSession, _, cx| view.new_session(cx)))
                    .on_action(cx.listener(|view, _: &Reconnect, _, cx| {
                        view.reconnect_from_ui(cx);
                    }))
                    .when(self.running(), |view| {
                        view.on_action(cx.listener(|view, _: &Terminate, window, cx| {
                            if let Some(id) = view.active.as_ref().map(|session| session.id) {
                                view.terminate(id, window, cx);
                            }
                        }))
                    })
            })
            .children((!self.embedded || self.connection_failed()).then(|| self.header(window, cx)))
            .children(
                (!self.message.is_empty() && self.message != "Connecting…").then(|| {
                    crate::hint("terminal-message", self.message.clone())
                        .px_3()
                        .py_1()
                        .truncate()
                        .text_sm()
                        .text_color(cx.theme().danger)
                        .child(self.message.clone())
                }),
            )
            .children(items.into_iter().enumerate().map(|(index, session)| {
                let id = session.id;
                Button::new(("session", index))
                    .label(format!(
                        "{} · {} · {}",
                        session.title,
                        session.cwd.display(),
                        id
                    ))
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.command(Command::Attach(id), cx);
                        view.activate(window, cx);
                    }))
            }))
            .child(
                div()
                    .id("terminal")
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .test_support()
                    .role(Role::Group)
                    .aria_label(
                        if matches!(self.final_status(), Some(Status::Failed { .. })) {
                            "Terminal failed"
                        } else if self.exited() {
                            "Terminal exited"
                        } else if self.running() {
                            "Terminal ready"
                        } else {
                            "Terminal pending"
                        },
                    )
                    .bg(canvas_background)
                    .p(px(f32::from(padding)))
                    .on_mouse_down(MouseButton::Right, cx.listener(Self::right_down))
                    .on_mouse_up(MouseButton::Right, cx.listener(Self::right_up))
                    .on_mouse_up_out(MouseButton::Right, cx.listener(Self::right_up))
                    .key_context(if self.embedded {
                        "Terminal"
                    } else {
                        "Terminal StandaloneTerminal"
                    })
                    .track_focus(&self.focus)
                    .cursor(
                        if window.modifiers().platform
                            && self.link_at(window.mouse_position()).is_some()
                        {
                            CursorStyle::PointingHand
                        } else {
                            CursorStyle::IBeam
                        },
                    )
                    .on_modifiers_changed(cx.listener(|_, _, _, cx| cx.notify()))
                    .on_key_down(cx.listener(Self::key_down))
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
                    .on_mouse_move(cx.listener(Self::mouse_move))
                    .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
                    .on_mouse_up_out(MouseButton::Left, cx.listener(Self::mouse_up))
                    .on_scroll(cx.listener(Self::wheel))
                    .child(
                        canvas(
                            |_, _, _| {},
                            move |bounds, _, window, cx| {
                                entity.update(cx, |view, cx| view.paint(bounds, window, cx))
                            },
                        )
                        .size_full(),
                    )
                    .map(|terminal| {
                        if self.embedded {
                            return terminal.into_any_element();
                        }
                        let view = cx.weak_entity();
                        terminal
                            .context_menu(move |menu, window, cx| {
                                let Some(view) = view.upgrade() else {
                                    return menu;
                                };
                                Self::edit_menu(crate::fit_menu(menu, window), &view, cx)
                            })
                            .occlude(true)
                            .into_any_element()
                    }),
            )
            .children((self.scroll_offset > 0).then(|| {
                let rows = self.scroll_offset;
                div().absolute().bottom_3().right_3().child(
                    crate::hint("hint-scroll-bottom", "Return to live output").child(
                        Button::new("scroll-bottom")
                            .icon(IconName::ArrowDownToLine)
                            .small()
                            .label(if rows == 1 {
                                "1 line up".into()
                            } else {
                                format!("{rows} lines up")
                            })
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.scroll(0, cx);
                                view.activate(window, cx);
                            })),
                    ),
                )
            }))
            .children((!self.embedded).then(|| {
                crate::hint("session-details", details.clone())
                    .truncate()
                    .px_3()
                    .py_1()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(details)
            }))
            .children(self.find_panel(cx))
    }
}
fn rgb_number(rgb: Rgb) -> u32 {
    (u32::from(rgb.0) << 16) | (u32::from(rgb.1) << 8) | u32::from(rgb.2)
}
pub(super) fn color(rgb: Rgb) -> Hsla {
    gpui_kit::rgb(rgb_number(rgb)).into()
}
pub(super) fn run(
    text: &str,
    family: &SharedString,
    rgb: Rgb,
    bold: bool,
    italic: bool,
) -> TextRun {
    let mut font = font(family.clone());
    if bold {
        font = font.bold();
    }
    if italic {
        font = font.italic();
    }
    TextRun {
        len: text.len(),
        font,
        color: color(rgb),
        background_color: None,
        underline: None,
        strikethrough: None,
    }
}

// Nerd Fonts may draw a private-use icon with a two-cell advance even though
// the terminal protocol assigns one column. Never change the PTY grid.
pub(super) fn private_glyph(text: &str) -> bool {
    matches!(
        text.chars().next(),
        Some('\u{e000}'..='\u{f8ff}' | '\u{f0000}'..='\u{ffffd}' | '\u{100000}'..='\u{10fffd}')
    )
}
fn icon_overhang(text: &str, col: usize, columns: usize, next: Option<&str>) -> bool {
    private_glyph(text) && col + 1 < columns && next == Some(" ")
}
#[cfg(test)]
mod tests {
    use super::{
        Arc, ColorSources, Command, Connection, PathBuf, Rgb, Screen, SessionId, SessionInfo, Size,
        Status, TerminalView, Updates, icon_overhang, settings,
    };
    use gpui_kit::{Hsla, TestAppContext, component::ActiveTheme, rgb};
    #[gpui_kit::test]
    fn signature_theme_live_terminal(cx: &mut TestAppContext) {
        use settings::ColorMode::{Dark, Light};
        let (connection, requests) = Connection::for_test();
        let id = SessionId::new();
        let mut emulator = tuty_terminal::Terminal::new(Size::default());
        emulator.advance(b"X\x1b[38;2;1;2;3mY");
        let screen = Arc::new(Screen::from(emulator.screen(0, Status::Running)));
        cx.update(gpui_kit::init);
        let handle = cx.add_window(|window, cx| {
            settings::Startup::for_test().install(window, cx);
            let mut view = TerminalView::with_connection(connection, window, cx);
            view.apply(
                Updates {
                    active: Some(SessionInfo {
                        id,
                        pid: 42,
                        cwd: PathBuf::from("/tmp"),
                        title: "Test".into(),
                        status: Status::Running,
                    }),
                    connected: Some(true),
                    screen: Some(screen.clone()),
                    ..Updates::default()
                },
                cx,
            );
            view
        });
        for (mode, dark, terminal, ui, bg) in [
            (Dark, "Tuty Dark", "Inherit", 0x0a0a0a, 0),
            (Dark, "Tuty Aubergine", "Inherit", 0x1c181e, 0x1c181e),
            (Light, "Tuty Aubergine", "Inherit", 0xfff8ee, 0xfff8ee),
            (Light, "Tuty Aubergine", "Tuty Dark", 0xfff8ee, 0),
            (Dark, "Tuty Aubergine", "Tuty Dark", 0x1c181e, 0),
            (Dark, "Tuty Aubergine", "Inherit", 0x1c181e, 0x1c181e),
        ] {
            cx.update(|cx| {
                handle
                    .update(cx, |_, window, cx| {
                        settings::change_for_test(window, cx, |a| {
                            a.appearance.theme = mode;
                            a.appearance.dark = dark.into();
                            a.terminal.theme = terminal.into();
                        });
                    })
                    .unwrap()
            });
            cx.run_until_parked();
            cx.update(|cx| {
                handle
                    .update(cx, |view, _, cx| {
                        assert_eq!(cx.theme().background, Hsla::from(rgb(ui)));
                        let colors = settings::colors(cx);
                        assert_eq!(colors.background, bg);
                        let active = view.active.as_ref().unwrap();
                        assert_eq!((active.id, active.pid), (id, 42));
                        assert!(Arc::ptr_eq(view.screen.as_ref().unwrap(), &screen));
                        let mut sources = ColorSources::decode(&screen.color_sources);
                        for (i, expected) in [colors.terminal_palette().foreground, Rgb(1, 2, 3)]
                            .into_iter()
                            .enumerate()
                        {
                            let source = sources.next().unwrap_or_default();
                            assert_eq!(
                                colors.resolve(
                                    source.foreground,
                                    screen.cells[i].foreground,
                                    false
                                ),
                                expected
                            );
                        }
                        assert_eq!(view.palette, Some(colors.terminal_palette()));
                    })
                    .unwrap()
            });
        }
        assert!(
            requests
                .try_iter()
                .any(|cmd| matches!(cmd, Command::Palette(_)))
        );
    }

    #[test]
    fn nerd_icons_can_use_a_space_but_not_text_or_the_next_row() {
        assert!(icon_overhang("", 1, 5, Some(" ")));
        assert!(icon_overhang("󰈺", 1, 5, Some(" ")));
        assert!(!icon_overhang("", 1, 5, Some("X")));
        assert!(!icon_overhang("", 4, 5, Some(" ")));
        assert!(!icon_overhang("界", 1, 5, Some(" ")));
    }
}
