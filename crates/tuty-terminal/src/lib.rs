//! Alacritty adapter. Engine types never leave this crate.
mod agents;
mod input;
mod output;
mod progress;
pub use agents::Reports;
use alacritty_terminal::{
    event::{Event, EventListener, WindowSize},
    grid::Dimensions,
    index::{Column, Line},
    term::{Config, Term, TermMode, cell::Flags},
    vte::ansi::{self, Color, NamedColor, Processor},
};
use std::{
    num::NonZeroUsize,
    sync::{Arc, Mutex},
};
use tuty_protocol::{
    Cell, ColorSources, Cursor, CursorShape, ErrorCode, Hyperlink, Input, Modes, OutputDirectory,
    PaletteColor, Rgb, Screen, Size, Status, TerminalPalette,
};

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
    keyboard: output::Keyboard,
    progress: progress::Tracker,
    view_palette: Option<TerminalPalette>,
    events: Events,
    size: Size,
    revision: u64,
    display_base: Option<(u64, Size, bool)>,
    title: String,
}
impl Terminal {
    pub fn reports(&mut self) -> &mut Reports {
        &mut self.progress.agents
    }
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
            keyboard: Default::default(),
            progress: Default::default(),
            view_palette: None,
            events,
            size,
            revision: 1,
            display_base: None,
            title: "Terminal".into(),
        }
    }
    /// Current helper metadata and the next deadline, even without PTY output.
    pub fn progress(&mut self) -> (tuty_protocol::ProgressSnapshot, Option<std::time::Instant>) {
        self.progress.snapshot()
    }

    /// Apply a control write in the same order as terminal output.
    pub fn set_progress(
        &mut self,
        value: Option<tuty_protocol::Progress>,
    ) -> (tuty_protocol::ProgressSnapshot, bool) {
        let previous = self.progress.snapshot().0;
        let snapshot = self.progress.set_cli(value);
        (snapshot, previous != snapshot)
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn title(&self) -> &str {
        &self.title
    }
    /// Clear output without sending anything to the child or erasing its input line.
    pub fn clear_output(&mut self) {
        if self.term.mode().contains(TermMode::ALT_SCREEN) {
            return;
        }
        let grid = self.term.grid_mut();
        let cursor = grid.cursor.point.line;
        let mut start = cursor;
        while start > Line(0)
            && grid[Line(start.0 - 1)][Column(usize::from(self.size.columns) - 1)]
                .flags
                .contains(Flags::WRAPLINE)
        {
            start.0 -= 1;
        }
        if start.0 > 0 {
            grid.reset_region(..start);
        }
        if cursor.0 + 1 < i32::from(self.size.rows) {
            grid.reset_region(Line(cursor.0 + 1)..);
        }
        grid.clear_history();
        self.display_base = None;
        self.changed();
    }
    pub fn changed(&mut self) {
        self.revision += 1;
    }
    /// Tag ordinary text with its output directory using the grid's shared
    /// hyperlink attribute. Real OSC 8 links always take precedence and the
    /// private tag is never exposed to the client as a URI.
    pub fn advance_in(&mut self, bytes: &[u8], directory: &std::path::Path) -> Vec<u8> {
        self.parse_output(bytes, directory.to_str())
    }

    /// Parse output and return replies which must be written even without a GUI.
    pub fn advance(&mut self, bytes: &[u8]) -> Vec<u8> {
        self.parse_output(bytes, None)
    }

    fn parse_output(&mut self, bytes: &[u8], directory: Option<&str>) -> Vec<u8> {
        let mut output = output::Output::new(&mut self.term, &mut self.keyboard, directory);
        self.progress.feed(bytes);
        self.parser.advance(&mut output, bytes);

        self.changed();
        let mut replies = Vec::new();
        let events = std::mem::take(&mut *self.events.0.lock().unwrap_or_else(|e| e.into_inner()));
        for event in events {
            match event {
                Event::PtyWrite(s) => replies.extend_from_slice(s.as_bytes()),
                Event::Title(s) => self.title = s,
                Event::ResetTitle => self.title = "Terminal".into(),
                Event::ColorRequest(i, format) => {
                    let Rgb(r, g, b) = self.query_color(i);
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
    pub fn cursor_column(&self) -> usize {
        self.term.renderable_content().cursor.point.column.0
    }

    pub fn screen(&self, offset: usize, status: Status) -> Screen {
        self.project(offset, status, None)
    }

    /// The sole interactive subscriber consumes damage. Passive snapshots never reset it.
    pub fn display(
        &mut self,
        offset: usize,
        status: Status,
        previous: Option<u64>,
        moved: bool,
    ) -> (Screen, Vec<bool>, bool) {
        use alacritty_terminal::term::TermDamage;
        let mut dirty = vec![true; usize::from(self.size.rows)];
        let alternate = self.term.mode().contains(TermMode::ALT_SCREEN);
        let full = self
            .display_base
            .as_ref()
            .is_none_or(|(revision, size, alt)| {
                Some(*revision) != previous || size != &self.size || alternate != *alt
            });
        self.display_base = Some((self.revision, self.size.clone(), alternate));
        if !full && !moved && offset == 0 {
            match self.term.damage() {
                TermDamage::Full => {}
                TermDamage::Partial(lines) => {
                    dirty.fill(false);
                    for line in lines {
                        dirty[line.line] = true;
                    }
                }
            }
        }
        self.term.reset_damage();
        (self.project(offset, status, Some(&dirty)), dirty, full)
    }

    fn project(&self, offset: usize, status: Status, dirty: Option<&[bool]>) -> Screen {
        let history = self.term.grid().history_size();
        let alternate = self.term.mode().contains(TermMode::ALT_SCREEN);
        let offset = if alternate { 0 } else { offset.min(history) };
        let columns = usize::from(self.size.columns);
        let mut cells = Vec::with_capacity(
            columns
                * dirty.map_or(usize::from(self.size.rows), |rows| {
                    rows.iter().filter(|v| **v).count()
                }),
        );
        let mut links: Vec<Hyperlink> = Vec::new();
        let mut directories: Vec<OutputDirectory> = Vec::new();
        // Keep explicit URLs out of the per-cell representation and bound
        // their contribution to the snapshot even for adversarial output.
        let mut link_bytes = 0;
        let mut color_sources = String::with_capacity(cells.capacity() * 2);
        for row in 0..usize::from(self.size.rows) {
            for col in 0..columns {
                let c = &self.term.grid()[Line(row as i32 - offset as i32)][Column(col)];
                if let Some(link) = c.hyperlink().filter(|_| !c.flags.contains(Flags::HIDDEN)) {
                    let index = row * columns + col;
                    let ordinary = link.id() == output::DIRECTORY_ID;
                    let directory = if ordinary {
                        Some(link.uri())
                    } else {
                        link.id().strip_prefix(output::RELATIVE_ID)
                    };
                    if let Some(directory) = directory
                        && directories
                            .last()
                            .is_none_or(|last| last.directory.as_os_str() != directory)
                        && link_bytes + directory.len() + 64 <= 128 * 1024
                    {
                        link_bytes += directory.len() + 64;
                        directories.push(OutputDirectory {
                            start: index,
                            directory: directory.into(),
                        });
                    }
                    if !ordinary {
                        if let Some(last) = links.last_mut().filter(|l| {
                            l.end == index
                                && l.uri == link.uri()
                                && directories.last().is_none_or(|d| d.start != index)
                        }) {
                            last.end += 1;
                        } else if link_bytes + link.uri().len() + 64 <= 128 * 1024 {
                            link_bytes += link.uri().len() + 64;
                            links.push(Hyperlink {
                                start: index,
                                end: index + 1,
                                uri: link.uri().into(),
                            });
                        }
                    }
                }
                if dirty.is_some_and(|rows| !rows[row]) {
                    continue;
                }
                let (fg, bg) = if c.flags.contains(Flags::INVERSE) {
                    (c.bg, c.fg)
                } else {
                    (c.fg, c.bg)
                };
                let dim = c.flags.contains(Flags::DIM);
                let mut foreground = self.color(fg);
                let background = self.color(bg);
                if dim {
                    foreground = dim_rgb(foreground);
                }
                let foreground_source = self.color_source(fg);
                let sources = ColorSources {
                    foreground: foreground_source,
                    background: self.color_source(bg),
                    dim_foreground: dim && foreground_source.is_some(),
                };
                sources.append(&mut color_sources);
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
            links,
            directories,
            color_sources,
            cursor_color: self.term.colors()[NamedColor::Cursor as usize]
                .map(|color| Rgb(color.r, color.g, color.b)),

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

    pub fn buffer_text(&self, lines: Option<NonZeroUsize>) -> Result<String, ErrorCode> {
        let history = if self.term.mode().contains(TermMode::ALT_SCREEN) {
            0
        } else {
            self.term.grid().history_size() as i32
        };
        let mut remaining = lines.map_or(usize::MAX, NonZeroUsize::get);
        let mut rows = Vec::new();
        let mut bytes = 0;
        let last_column = usize::from(self.size.columns) - 1;
        for row in (-history..i32::from(self.size.rows)).rev() {
            let row = Line(row);
            let wraps = !rows.is_empty() && self.row_wraps(row, last_column);
            let boundary = !rows.is_empty() && !wraps;
            if boundary {
                remaining -= 1;
                if remaining == 0 {
                    break;
                }
            }
            let mut text = self.row_text(row, 0, last_column);
            if !wraps {
                text.truncate(text.trim_end().len());
            }
            if rows.is_empty() && text.is_empty() {
                continue;
            }
            if boundary {
                text.push('\n');
            }
            bytes += json_string_body_len(&text);
            // Leave room for the response envelope and the string delimiters.
            if bytes > tuty_protocol::MAX_RESPONSE_FRAME - 128 {
                return Err(ErrorCode::OutputTooLarge);
            }
            rows.push(text);
        }
        Ok(rows.into_iter().rev().collect())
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
            let row_index = Line(row as i32 - offset as i32);
            let continues = row < end / columns;
            let wraps = continues && self.row_wraps(row_index, columns - 1);
            let line = self.row_text(row_index, left, right);
            text.push_str(if wraps { &line } else { line.trim_end() });
            if continues && !wraps {
                text.push('\n');
            }
        }
        text
    }

    pub fn search_geometry(&self) -> (i32, usize, usize) {
        let history = if self.term.mode().contains(TermMode::ALT_SCREEN) {
            0
        } else {
            self.term.grid().history_size() as i32
        };
        (
            -history,
            usize::from(self.size.rows),
            usize::from(self.size.columns),
        )
    }
    /// Copy a row with its UTF-8 byte to display column mapping, including combining marks.
    pub fn search_row(&self, row: i32) -> (String, Vec<usize>, bool) {
        let last = usize::from(self.size.columns) - 1;
        let wrap = self.row_wraps(Line(row), last);
        let line = &self.term.grid()[Line(row)];
        // Log lines are often much shorter than the PTY. Skip padding
        // before building a byte-to-column map, preserving wrapped spaces.
        let mut end = last + 1;
        if !wrap {
            while end > 0 {
                let cell = &line[Column(end - 1)];
                if cell.c != ' ' || cell.zerowidth().is_some() {
                    break;
                }
                end -= 1;
            }
        }
        let mut text = String::with_capacity(end);
        let mut columns = Vec::with_capacity(end);
        for col in 0..end {
            let cell = &line[Column(col)];
            if cell
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
            {
                continue;
            }
            text.push(cell.c);
            if let Some(extra) = cell.zerowidth() {
                text.extend(extra);
            }
            columns.resize(text.len(), col);
        }
        if !wrap {
            text.truncate(text.trim_end().len());
            columns.truncate(text.len());
        }
        (text, columns, wrap)
    }
    fn row_text(&self, row: Line, left: usize, right: usize) -> String {
        let mut line = String::new();
        for col in left..=right {
            let cell = &self.term.grid()[row][Column(col)];
            if !cell
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
            {
                line.push(cell.c);
                if let Some(extra) = cell.zerowidth() {
                    line.extend(extra);
                }
            }
        }
        line
    }

    fn row_wraps(&self, row: Line, last_column: usize) -> bool {
        self.term.grid()[row][Column(last_column)]
            .flags
            .contains(Flags::WRAPLINE)
    }
    pub fn input(&self, input: Input) -> Vec<u8> {
        input::encode(
            input,
            self.keyboard.input_mode(*self.term.mode()),
            &self.size,
        )
    }
    fn color(&self, color: Color) -> Rgb {
        match color {
            Color::Spec(rgb) => Rgb(rgb.r, rgb.g, rgb.b),
            Color::Indexed(i) => self.palette(i as usize),
            Color::Named(name) => self.palette(name as usize),
        }
    }
    fn color_source(&self, color: Color) -> Option<PaletteColor> {
        let index = match color {
            Color::Spec(_) => return None,
            Color::Indexed(index) => usize::from(index),
            Color::Named(name) => name as usize,
        };
        if self.term.colors()[index].is_some() {
            return None;
        }
        match index {
            0..=15 => Some(PaletteColor::Ansi(index as u8)),
            259..=266 => Some(PaletteColor::DimAnsi((index - 259) as u8)),
            index if index == NamedColor::Background as usize => Some(PaletteColor::Background),
            index
                if index == NamedColor::Foreground as usize
                    || index == NamedColor::BrightForeground as usize
                    || index == NamedColor::DimForeground as usize =>
            {
                Some(PaletteColor::Foreground)
            }
            _ => None,
        }
    }

    /// Update the defaults reported through OSC color queries for the controlling view.
    pub fn set_view_palette(&mut self, palette: Option<TerminalPalette>) {
        self.view_palette = palette;
    }

    fn query_color(&self, index: usize) -> Rgb {
        if let Some(color) = self.term.colors()[index] {
            return Rgb(color.r, color.g, color.b);
        }
        if let Some(palette) = self.view_palette {
            match index {
                0..=15 => return palette.ansi[index],
                index if index == NamedColor::Foreground as usize => return palette.foreground,
                index if index == NamedColor::Background as usize => return palette.background,
                index if index == NamedColor::Cursor as usize => return palette.cursor,
                _ => {}
            }
        }
        self.palette(index)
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
                dim_rgb(c)
            }
            _ => Rgb(220, 223, 228),
        }
    }
}
fn dim_rgb(color: Rgb) -> Rgb {
    Rgb(color.0 / 2, color.1 / 2, color.2 / 2)
}

fn json_string_body_len(text: &str) -> usize {
    text.bytes()
        .map(|byte| match byte {
            b'"' | b'\\' | b'\x08' | b'\t' | b'\n' | b'\x0c' | b'\r' => 2,
            0..=0x1f => 6,
            _ => 1,
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tuty_protocol::Key;

    #[test]
    fn clear_keeps_prompt_and_respects_alternate() {
        let mut t = Terminal::new(Size {
            columns: 8,
            rows: 3,
            ..Size::default()
        });
        t.advance(b"one\r\ntwo\r\nthree\r\n$ abcdefgh");
        t.clear_output();
        assert_eq!(t.buffer_text(None).unwrap().trim(), "$ abcdefgh");
        t.advance(b"\x1b[?1049hvim");
        let before = t.visible_text(0);
        t.clear_output();
        assert_eq!(before, t.visible_text(0));
    }
    #[test]
    fn search_keeps_wrapped_spaces_and_mapped_combining_marks() {
        let mut terminal = Terminal::new(Size {
            columns: 8,
            rows: 3,
            ..Size::default()
        });
        terminal.advance("log     界 \u{301}".as_bytes());
        assert_eq!(
            terminal.search_row(0),
            ("log     ".into(), (0..8).collect(), true)
        );
        assert_eq!(
            terminal.search_row(1),
            ("界 \u{301}".into(), vec![0, 0, 0, 2, 2, 2], false)
        );
        assert_eq!(terminal.search_row(2), (String::new(), vec![], false));
    }

    #[test]
    fn buffer_text_reads_wrapped_history_and_excludes_inactive_alternate_buffer() {
        let mut terminal = Terminal::new(Size {
            columns: 8,
            rows: 3,
            ..Size::default()
        });
        terminal.advance("first\r\n1111111 2222\r\n123456789界\r\nlast\r\n\r\n".as_bytes());
        assert_eq!(
            terminal.buffer_text(None).unwrap(),
            "first\n1111111 2222\n123456789界\nlast"
        );
        assert_eq!(
            terminal.buffer_text(NonZeroUsize::new(2)).unwrap(),
            "123456789界\nlast"
        );
        terminal.advance(b"\x1b[?1049h\x1b[Halt");
        assert_eq!(terminal.buffer_text(None).unwrap(), "alt");
        terminal.advance(b"\x1b[?1049l");
        assert_eq!(terminal.buffer_text(NonZeroUsize::new(1)).unwrap(), "last");
    }

    #[test]
    fn terminal_text_limit_counts_json_escapes_and_utf8() {
        let text = "я界\"\\\n\r\t\u{8}\u{c}\0\u{1f}";
        assert_eq!(
            json_string_body_len(text),
            serde_json::to_string(text).unwrap().len() - 2
        );
    }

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
    fn screen_keeps_theme_roles_separate_from_explicit_colors() {
        let mut terminal = Terminal::new(Size::default());
        terminal.advance(b"A\x1b[31mB\x1b[0;7mC\x1b[0;2mD\x1b[0;38;2;220;223;228mE\x1b[0m");
        let screen = terminal.screen(0, Status::Running);
        let sources =
            |screen: &Screen| ColorSources::decode(&screen.color_sources).collect::<Vec<_>>();
        let roles = sources(&screen);
        assert_eq!(roles.len(), screen.cells.len());
        assert_eq!(roles[0].foreground, Some(PaletteColor::Foreground));
        assert_eq!(roles[1].foreground, Some(PaletteColor::Ansi(1)));
        assert_eq!(roles[2].foreground, Some(PaletteColor::Background));
        assert_eq!(roles[2].background, Some(PaletteColor::Foreground));
        assert!(roles[3].dim_foreground);
        assert_eq!(roles[4].foreground, None);
        assert_eq!(screen.cells[0].foreground, screen.cells[4].foreground);

        terminal.advance(b"\x1b]4;1;#123456\x07\x1b]11;#abcdef\x07");
        let screen = terminal.screen(0, Status::Running);
        let roles = sources(&screen);
        assert_eq!(roles[1].foreground, None);
        assert_eq!(screen.cells[1].foreground, Rgb(0x12, 0x34, 0x56));
        assert_eq!(roles[1].background, None);
        assert_eq!(screen.cells[1].background, Rgb(0xab, 0xcd, 0xef));
    }

    #[test]
    fn osc_links_share_one_target_across_cells_and_stop_at_the_terminator() {
        let mut terminal = Terminal::new(Size::default());
        terminal.advance(b"X\x1b]8;;file:///tmp/file.rs\x1b\\source\x1b]8;;\x1b\\!");
        let screen = terminal.screen(0, Status::Running);
        assert_eq!(screen.links.len(), 1);
        let link = &screen.links[0];
        assert_eq!(
            (link.start, link.end, link.uri.as_str()),
            (1, 7, "file:///tmp/file.rs")
        );
    }

    #[test]
    fn restoring_the_cursor_does_not_restore_an_old_output_directory() {
        for (save, restore) in [
            ("\x1b7", "\x1b8"),
            ("\x1b7", "\x1b[?2026h\x1b8"),
            ("\x1b[s", "\x1b[u"),
            ("\x1b[?1049h", "\x1b[?1049l"),
            ("", "\x1bc"),
        ] {
            let mut t = Terminal::new(Size::default());
            t.advance_in(format!("{save}STAGE").as_bytes(), "/a".as_ref());
            t.advance_in(format!("{restore}note.rs").as_bytes(), "/b".as_ref());
            if restore.starts_with("\x1b[?2026h") {
                assert_eq!(t.screen(0, Status::Running).cells[0].text, "S");
                t.advance_in(b"\x1b[?2026l", "/b".as_ref());
            }
            let screen = t.screen(0, Status::Running);
            assert_eq!(screen.cells[0].text, "n");
            let tag = screen.directories.first().expect("directory after restore");
            assert_eq!(tag.start, 0);
            assert_eq!(tag.directory.to_str(), Some("/b"), "{restore:?}");
        }
    }

    #[test]
    fn synchronized_output_keeps_explicit_links_and_retags_after_their_terminator() {
        let mut tagged = Terminal::new(Size::default());
        let mut bare = Terminal::new(Size::default());
        for (dir, bytes) in [
            ("/a", "\x1b7STAGE"),
            (
                "/b",
                "\x1b[?2026h\x1b8\x1b]8;;https://example.org\x07web\x1b]8;;\x07note.rs\x1b[?2026l",
            ),
            (
                "/b",
                "\x1b[6n\x1b[?2004h\x1b]2;Title\x07\r\n\x1b[32m界\x1b[0m",
            ),
        ] {
            assert_eq!(
                tagged.advance_in(bytes.as_bytes(), dir.as_ref()),
                bare.advance(bytes.as_bytes())
            );
        }
        let mut screen = tagged.screen(0, Status::Running);
        assert_eq!(screen.links[0].uri, "https://example.org");
        assert_eq!(screen.directories[0].directory.to_str(), Some("/b"));
        assert_eq!(screen.directories[0].start, 3);
        screen.directories.clear();
        assert_eq!(
            serde_json::to_value(screen).unwrap(),
            serde_json::to_value(bare.screen(0, Status::Running)).unwrap()
        );
    }

    #[test]
    fn output_directories_follow_the_grid_and_do_not_replace_explicit_links() {
        let mut t = Terminal::new(Size {
            columns: 12,
            rows: 2,
            ..Size::default()
        });
        t.advance_in(b"note.rs\r\n", "/first".as_ref());
        t.advance_in(b"\x1b]8;;https://example.org\x07web", "/second".as_ref());
        t.advance_in(b"\x1b]8;;\x07 new.rs\r\n", "/second".as_ref());
        let screen = t.screen(1, Status::Running);
        assert_eq!(screen.links.len(), 1);
        assert_eq!(screen.links[0].uri, "https://example.org");
        assert_eq!(screen.directories.len(), 2);
        assert_eq!(screen.directories[0].directory.to_str(), Some("/first"));
        assert_eq!(screen.directories[1].directory.to_str(), Some("/second"));
        t.resize(Size {
            columns: 9,
            rows: 5,
            ..Size::default()
        });
        let screen = t.screen(usize::MAX, Status::Running);
        assert_eq!(screen.links.len(), 1);
        assert_eq!(screen.directories.len(), 2);
        assert_eq!(screen.directories[0].directory.to_str(), Some("/first"));
        assert_eq!(screen.directories[1].directory.to_str(), Some("/second"));
    }

    #[test]
    fn smallest_valid_screen_handles_a_wide_glyph() {
        assert!(
            !Size {
                columns: 1,
                ..Size::default()
            }
            .is_valid()
        );
        let size = Size {
            columns: Size::MIN_COLUMNS,
            rows: 1,
            ..Size::default()
        };
        assert!(size.is_valid());
        let mut terminal = Terminal::new(size);
        terminal.advance("界".as_bytes());
        let screen = terminal.screen(0, Status::Running);
        assert_eq!(screen.cells[0].text, "界");
        assert!(screen.cells[1].spacer);
    }

    #[test]
    fn largest_valid_screen_fits_one_response() {
        let size = Size {
            columns: Size::MAX_COLUMNS,
            rows: Size::MAX_ROWS,
            ..Size::default()
        };
        assert!(size.is_valid());
        let cells = usize::from(size.columns) * usize::from(size.rows);
        let mut terminal = Terminal::new(size);
        terminal.advance(&b"\x1b[31mX\x1b[32mY".repeat(cells / 2));
        let screen = terminal.screen(0, Status::Running);
        assert_eq!(screen.color_sources.len(), cells * 2);
        let response = tuty_protocol::Response::Screen(screen);
        let bytes = serde_json::to_vec(&response).unwrap().len();
        assert!(bytes <= tuty_protocol::MAX_RESPONSE_FRAME, "{bytes} bytes");
    }

    #[test]
    fn osc_reports_the_view_palette_and_honors_application_overrides() {
        let mut terminal = Terminal::new(Size::default());
        let background = Rgb(0xf8, 0xf9, 0xfc);
        terminal.set_view_palette(Some(TerminalPalette {
            foreground: Rgb(0x26, 0x2a, 0x33),
            background,
            cursor: Rgb(0x26, 0x2a, 0x33),
            ansi: [Rgb(1, 2, 3); 16],
        }));
        let response = terminal.advance(b"\x1b]11;?\x07");
        assert_eq!(response, b"\x1b]11;rgb:f8f8/f9f9/fcfc\x07");
        terminal.advance(b"\x1b]11;#abcdef\x07");
        assert_eq!(
            terminal.advance(b"\x1b]11;?\x07"),
            b"\x1b]11;rgb:abab/cdcd/efef\x07"
        );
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
