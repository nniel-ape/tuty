//! Alacritty adapter. Engine types never leave this crate.
mod input;
use alacritty_terminal::{
    event::{Event, EventListener, WindowSize},
    grid::Dimensions,
    index::{Column, Line},
    term::{Config, Term, TermMode, cell::Flags},
    vte::ansi::{self, Color, NamedColor, Processor},
};
use std::sync::{Arc, Mutex};
use tuty_protocol::{Cell, Cursor, CursorShape, Input, Modes, Rgb, Screen, Size, Status};

#[derive(Clone, Default)]
struct Events(Arc<Mutex<Vec<Event>>>);
impl EventListener for Events {
    fn send_event(&self, event: Event) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).push(event);
    }
}
struct Geometry(Size);
impl Dimensions for Geometry {
    fn total_lines(&self) -> usize {
        self.screen_lines()
    }
    fn screen_lines(&self) -> usize {
        usize::from(self.0.rows)
    }
    fn columns(&self) -> usize {
        usize::from(self.0.columns)
    }
}

/// The session owner serializes calls. Only viewport cells are projected on demand.
pub struct Terminal {
    term: Term<Events>,
    parser: Processor,
    events: Events,
    size: Size,
    revision: u64,
    title: String,
}
impl Terminal {
    pub fn new(size: Size) -> Self {
        let events = Events::default();
        let config = Config {
            scrolling_history: 10_000,
            ..Config::default()
        };
        let term = Term::new(config, &Geometry(size.clone()), events.clone());
        Self {
            term,
            parser: Processor::new(),
            events,
            size,
            revision: 1,
            title: "Terminal".into(),
        }
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn title(&self) -> &str {
        &self.title
    }
    pub fn changed(&mut self) {
        self.revision += 1;
    }
    /// Parse output and return replies which must be written even without a GUI.
    pub fn advance(&mut self, bytes: &[u8]) -> Vec<u8> {
        self.parser.advance(&mut self.term, bytes);
        self.changed();
        let mut replies = Vec::new();
        let events = std::mem::take(&mut *self.events.0.lock().unwrap_or_else(|e| e.into_inner()));
        for event in events {
            match event {
                Event::PtyWrite(s) => replies.extend_from_slice(s.as_bytes()),
                Event::Title(s) => self.title = s,
                Event::ResetTitle => self.title = "Terminal".into(),
                Event::ColorRequest(i, format) => {
                    let Rgb(r, g, b) = self.palette(i);
                    replies.extend_from_slice(format(ansi::Rgb { r, g, b }).as_bytes());
                }
                Event::TextAreaSizeRequest(format) => replies.extend_from_slice(
                    format(WindowSize {
                        num_lines: self.size.rows,
                        num_cols: self.size.columns,
                        cell_width: self.size.cell_width,
                        cell_height: self.size.cell_height,
                    })
                    .as_bytes(),
                ),
                // OSC52 is deliberately disabled in this prototype; explicit copy/paste is supported.
                Event::ClipboardLoad(_, format) => replies.extend_from_slice(format("").as_bytes()),
                _ => {}
            }
        }
        replies
    }
    pub fn resize(&mut self, size: Size) {
        if self.size != size {
            self.term.resize(Geometry(size.clone()));
            self.size = size;
            self.changed();
        }
    }
    pub fn screen(&self, offset: usize, status: Status) -> Screen {
        let history = self.term.grid().history_size();
        let alternate = self.term.mode().contains(TermMode::ALT_SCREEN);
        let offset = if alternate { 0 } else { offset.min(history) };
        let columns = usize::from(self.size.columns);
        let mut cells = Vec::with_capacity(columns * usize::from(self.size.rows));
        for row in 0..usize::from(self.size.rows) {
            for col in 0..columns {
                let c = &self.term.grid()[Line(row as i32 - offset as i32)][Column(col)];
                let mut foreground = self.color(c.fg);
                let mut background = self.color(c.bg);
                if c.flags.contains(Flags::INVERSE) {
                    std::mem::swap(&mut foreground, &mut background);
                }
                if c.flags.contains(Flags::DIM) {
                    foreground = Rgb(foreground.0 / 2, foreground.1 / 2, foreground.2 / 2);
                }
                let mut text = if c.flags.contains(Flags::HIDDEN) {
                    " ".into()
                } else {
                    c.c.to_string()
                };
                if let Some(extra) = c.zerowidth() {
                    for ch in extra {
                        text.push(*ch);
                    }
                }
                cells.push(Cell {
                    text,
                    foreground,
                    background,
                    bold: c.flags.contains(Flags::BOLD),
                    italic: c.flags.contains(Flags::ITALIC),
                    underline: c.flags.intersects(Flags::ALL_UNDERLINES),
                    strike: c.flags.contains(Flags::STRIKEOUT),
                    wide: c.flags.contains(Flags::WIDE_CHAR),
                    wrapline: c.flags.contains(Flags::WRAPLINE),
                    spacer: c
                        .flags
                        .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER),
                });
            }
        }
        let cursor = self.term.renderable_content().cursor;
        Screen {
            revision: self.revision,
            size: self.size.clone(),
            cells,
            cursor: Cursor {
                column: cursor.point.column.0,
                row: cursor.point.line.0.max(0) as usize,
                visible: offset == 0 && cursor.shape != ansi::CursorShape::Hidden,
                shape: match cursor.shape {
                    ansi::CursorShape::Beam => CursorShape::Beam,
                    ansi::CursorShape::Underline => CursorShape::Underline,
                    _ => CursorShape::Block,
                },
            },
            modes: Modes {
                alternate_screen: alternate,
                application_cursor: self.term.mode().contains(TermMode::APP_CURSOR),
                bracketed_paste: self.term.mode().contains(TermMode::BRACKETED_PASTE),
                mouse: self.term.mode().intersects(TermMode::MOUSE_MODE),
            },
            history_lines: history,
            scroll_offset: offset,
            title: self.title.clone(),
            status,
        }
    }
    pub fn visible_text(&self, offset: usize) -> String {
        let cells = usize::from(self.size.rows) * usize::from(self.size.columns);
        self.copy(offset, 0, cells - 1)
            .trim_end_matches('\n')
            .to_owned()
    }
    pub fn copy(&self, offset: usize, start: usize, end: usize) -> String {
        let columns = usize::from(self.size.columns);
        let size = columns * usize::from(self.size.rows);
        if start >= size || end >= size {
            return String::new();
        }
        let (start, end) = (start.min(end), start.max(end));
        let offset = if self.term.mode().contains(TermMode::ALT_SCREEN) {
            0
        } else {
            offset.min(self.term.grid().history_size())
        };
        let mut text = String::new();
        for row in start / columns..=end / columns {
            let mut line = String::new();
            let left = if row == start / columns {
                start % columns
            } else {
                0
            };
            let right = if row == end / columns {
                end % columns
            } else {
                columns - 1
            };
            for col in left..=right {
                let c = &self.term.grid()[Line(row as i32 - offset as i32)][Column(col)];
                if !c
                    .flags
                    .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
                {
                    line.push(c.c);
                    if let Some(extra) = c.zerowidth() {
                        line.extend(extra);
                    }
                }
            }
            text.push_str(line.trim_end());
            let wrapped = self.term.grid()[Line(row as i32 - offset as i32)][Column(columns - 1)]
                .flags
                .contains(Flags::WRAPLINE);
            if row < end / columns && !wrapped {
                text.push('\n');
            }
        }
        text
    }
    pub fn input(&self, input: Input) -> Vec<u8> {
        input::encode(input, *self.term.mode(), &self.size)
    }
    fn color(&self, color: Color) -> Rgb {
        match color {
            Color::Spec(rgb) => Rgb(rgb.r, rgb.g, rgb.b),
            Color::Indexed(i) => self.palette(i as usize),
            Color::Named(name) => self.palette(name as usize),
        }
    }
    fn palette(&self, i: usize) -> Rgb {
        if let Some(c) = self.term.colors()[i] {
            return Rgb(c.r, c.g, c.b);
        }
        const BASE: [Rgb; 16] = [
            Rgb(30, 33, 39),
            Rgb(224, 108, 117),
            Rgb(152, 195, 121),
            Rgb(229, 192, 123),
            Rgb(97, 175, 239),
            Rgb(198, 120, 221),
            Rgb(86, 182, 194),
            Rgb(171, 178, 191),
            Rgb(92, 99, 112),
            Rgb(224, 108, 117),
            Rgb(152, 195, 121),
            Rgb(229, 192, 123),
            Rgb(97, 175, 239),
            Rgb(198, 120, 221),
            Rgb(86, 182, 194),
            Rgb(255, 255, 255),
        ];
        match i {
            0..=15 => BASE[i],
            16..=231 => {
                let n = i - 16;
                let level = |n: usize| if n == 0 { 0 } else { (55 + n * 40) as u8 };
                Rgb(level(n / 36), level(n / 6 % 6), level(n % 6))
            }
            232..=255 => {
                let n = (8 + (i - 232) * 10) as u8;
                Rgb(n, n, n)
            }
            n if n == NamedColor::Background as usize => Rgb(30, 33, 39),
            259..=266 => {
                let c = BASE[i - 259];
                Rgb(c.0 / 2, c.1 / 2, c.2 / 2)
            }
            _ => Rgb(220, 223, 228),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use tuty_protocol::Key;
    #[test]
    fn replies_without_display_and_unicode() {
        let mut t = Terminal::new(Size::default());
        t.advance("界e\u{301}".as_bytes());
        let s = t.screen(0, Status::Running);
        assert_eq!(s.cells[0].text, "界");
        assert!(s.cells[1].spacer);
        assert_eq!(s.cells[2].text, "e\u{301}");
        assert_eq!(t.advance(b"\x1b[6n"), b"\x1b[1;4R");
    }
    #[test]
    fn alternate_screen_history_and_copy() {
        let mut t = Terminal::new(Size {
            rows: 2,
            columns: 5,
            ..Size::default()
        });
        t.advance(b"first\r\nsecond\r\nthird");
        let s = t.screen(1, Status::Running);
        assert!(s.history_lines > 0);
        assert!(!t.copy(1, 0, 9).is_empty());
        t.advance(b"\x1b[?1049hvim");
        assert!(t.screen(99, Status::Running).modes.alternate_screen);
        assert_eq!(t.screen(99, Status::Running).scroll_offset, 0);
        t.advance(b"\x1b[?1049l");
        assert!(!t.screen(0, Status::Running).modes.alternate_screen);
    }
    #[test]
    fn keys_follow_modes_and_paste_is_framed() {
        let mut t = Terminal::new(Size::default());
        let up = || {
            Input::Key(Key {
                name: "up".into(),
                control: false,
                alt: false,
                shift: false,
            })
        };
        assert_eq!(t.input(up()), b"\x1b[A");
        t.advance(b"\x1b[?1h\x1b[?2004h");
        assert_eq!(t.input(up()), b"\x1bOA");
        assert_eq!(
            t.input(Input::Paste("hello\nworld".into())),
            b"\x1b[200~hello\nworld\x1b[201~"
        );
    }
}
