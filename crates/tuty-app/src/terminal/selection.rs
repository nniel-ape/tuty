//! Selection bounds are inclusive indices into the displayed screen snapshot.
use tuty_session::Frame as Screen;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Unit {
    Cell,
    Word,
    Url,
    Line,
}

pub(super) struct Anchor {
    first: usize,
    last: usize,
    unit: Unit,
}

impl Anchor {
    pub fn new(screen: &Screen, index: usize, clicks: usize) -> Self {
        let unit = match clicks {
            0 | 1 => Unit::Cell,
            2 => Unit::Word,
            _ => Unit::Line,
        };
        let (first, last) = bounds(screen, index, unit);
        Self { first, last, unit }
    }

    pub fn extend(&self, screen: &Screen, index: usize) -> Option<(usize, usize)> {
        let (first, last) = bounds(screen, index, self.unit);
        if self.unit == Unit::Cell && first == self.first {
            // Moving focus with a single click never leaves a selected cell.
            return None;
        }
        Some((self.first.min(first), self.last.max(last)))
    }
}

pub(super) fn bounds(screen: &Screen, index: usize, unit: Unit) -> (usize, usize) {
    let cells = &screen.cells;
    let columns = usize::from(screen.size.columns);
    let mut first = index;
    if cells[first].spacer && first > 0 && cells[first - 1].wide {
        first -= 1;
    }
    let mut last = (first + usize::from(cells[first].wide)).min(cells.len() - 1);
    // Cross a physical row boundary only at a soft wrap.
    let joined = |left: usize| !(left + 1).is_multiple_of(columns) || cells[left].wrapline;
    match unit {
        Unit::Cell => {}
        Unit::Word | Unit::Url => {
            let category = |i: usize| {
                let i = if cells[i].spacer && i > 0 { i - 1 } else { i };
                match cells[i].text.chars().next() {
                    None => None,
                    Some(c) if c.is_whitespace() => Some(' '),
                    Some('=') if unit == Unit::Url => None,
                    Some(c) if "()[]{}<>\"'\u{60},;|=".contains(c) => Some(c),
                    _ => None,
                }
            };
            let word = category(first);
            while first > 0 && joined(first - 1) && category(first - 1) == word {
                first -= 1;
            }
            while last + 1 < cells.len() && joined(last) && category(last + 1) == word {
                last += 1;
            }
        }
        Unit::Line => {
            first -= first % columns;
            while first >= columns && cells[first - 1].wrapline {
                first -= columns;
            }
            last = (index / columns + 1) * columns - 1;
            while last + columns < cells.len() && cells[last].wrapline {
                last += columns;
            }
        }
    }
    (first, last)
}

pub(super) fn screen_text(screen: &Screen) -> Option<(usize, usize)> {
    screen
        .cells
        .iter()
        .rposition(|cell| !cell.spacer && !cell.text.trim().is_empty())
        .map(|last| (0, bounds(screen, last, Unit::Cell).1))
}

/// Follow the same cells across an update. A different column count changes
/// every row's start index, even if the selected word hasn't moved.
pub(super) fn reproject(
    (start, end): (usize, usize),
    old: &Screen,
    current: &Screen,
) -> Option<(usize, usize)> {
    let columns = usize::from(old.size.columns);
    let width = usize::from(current.size.columns);
    let project = |index: usize| {
        let col = index % columns;
        (col < width).then_some(index / columns * width + col)
    };
    let first = project(start)?;
    let last = if end % columns == columns - 1 {
        (end / columns + 1) * width - 1
    } else {
        project(end)?
    };
    if last >= current.cells.len() {
        return None;
    }
    let same = if columns == width {
        old.cells
            .range(start..=end)
            .zip(current.cells.range(first..=last))
            .all(|(a, b)| {
                a.text == b.text
                    && a.spacer == b.spacer
                    && a.wide == b.wide
                    && a.wrapline == b.wrapline
            })
    } else {
        text(old, (start, end)) == text(current, (first, last))
    };
    same.then_some((first, last))
}

pub(super) fn text(screen: &Screen, (start, end): (usize, usize)) -> String {
    let columns = usize::from(screen.size.columns);
    let mut result = String::new();
    for row in start / columns..=end / columns {
        let first = start.max(row * columns);
        let last = end.min((row + 1) * columns - 1);
        for cell in screen.cells.range(first..=last) {
            if !cell.spacer {
                result.push_str(&cell.text);
            }
        }
        if last == end || !screen.cells[last].wrapline {
            // Trim terminal padding per hard line. Keep spaces at soft wraps
            // and keep empty lines between two non-empty lines.
            result.truncate(result.trim_end_matches([' ', '\t']).len());
            if last < end {
                result.push('\n');
            }
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use tuty_protocol::{Size, Status};
    use tuty_terminal::Terminal;

    #[test]
    fn word_and_line_follow_soft_wraps_and_wide_cells_in_both_directions() {
        let mut term = Terminal::new(Size {
            columns: 8,
            rows: 4,
            ..Size::default()
        });
        term.advance("one 世界foo\r\nnext".as_bytes());
        let screen = Screen::from(term.screen(0, Status::Running));
        let word = Anchor::new(&screen, 5, 2);
        assert_eq!(word.extend(&screen, 5), Some((4, 10)));
        assert_eq!(text(&screen, (4, 10)), "世界foo");
        assert_eq!(word.extend(&screen, 1), Some((0, 10)));
        assert_eq!(word.extend(&screen, 16), Some((4, 19)));
        let line = Anchor::new(&screen, 10, 3);
        assert_eq!(line.extend(&screen, 10), Some((0, 15)));
        assert_eq!(line.extend(&screen, 16), Some((0, 23)));
        assert_eq!(screen_text(&screen), Some((0, 19)));
        let single = Anchor::new(&screen, 5, 1);
        assert_eq!(single.extend(&screen, 4), None);
        assert_eq!(single.extend(&screen, 1), Some((1, 5)));
    }

    #[test]
    fn a_selection_survives_resizing_only_while_the_same_text_is_visible() {
        let snapshot = |columns, content: &str| {
            let mut term = Terminal::new(Size {
                columns,
                rows: 4,
                ..Size::default()
            });
            term.advance(content.as_bytes());
            Screen::from(term.screen(0, Status::Running))
        };
        let old = snapshot(8, "one\r\ntwo");
        let next = snapshot(12, "one\r\ntwo\r\nthree");
        assert_eq!(reproject((8, 10), &old, &next), Some((12, 14)));
        assert_eq!(reproject((0, 15), &old, &next), Some((0, 23)));
        assert_eq!(reproject((8, 10), &old, &snapshot(8, "one\r\nten")), None);
        assert_eq!(reproject((0, 15), &old, &snapshot(12, "new\r\ntext")), None);
        assert_eq!(
            text(&snapshot(4, "one two\r\n\r\nend"), (0, 15)),
            "one two\n\nend"
        );
    }
}
