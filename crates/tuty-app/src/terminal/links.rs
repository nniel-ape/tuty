//! Map terminal link targets back to the cells that display them.
use super::selection::{Unit, bounds, text};
use std::ops::Range;
use tuty_editor::Link;
use tuty_session::Frame as Screen;

pub(super) type Hit = (Vec<Range<usize>>, Link);

// Bound the scan even when a viewport is filled with path-like output.
const MAX_WRAPPED_FRAGMENTS: usize = 16;

pub(super) fn at(screen: &Screen, index: usize) -> Option<Hit> {
    if let Some(target) = screen
        .links
        .iter()
        .find(|l| (l.start..l.end).contains(&index))
    {
        let link = with_directory(screen, target.start, Link::parse(&target.uri)?);
        return Some((one_span(target.start..target.end), link));
    }
    wrapped(screen, index).or_else(|| contiguous(screen, index))
}

fn one_span(range: Range<usize>) -> Vec<Range<usize>> {
    std::iter::once(range).collect()
}

fn directory(screen: &Screen, index: usize) -> Option<&std::path::Path> {
    screen
        .directories
        .iter()
        .rev()
        .find(|row| row.start <= index)
        .map(|row| row.directory.as_path())
}

fn with_directory(screen: &Screen, index: usize, mut link: Link) -> Link {
    if let Link::File(file) = &mut link {
        file.location.directory = directory(screen, index).map(std::path::Path::to_path_buf);
    }
    link
}

fn contiguous(screen: &Screen, index: usize) -> Option<Hit> {
    let (start, end) = bounds(screen, index, Unit::Line);
    let mut quote = None;
    let mut quoted = None;
    for (offset, cell) in screen.cells.range(start..=end).enumerate() {
        let i = start + offset;
        let c = cell.text.as_str();
        if matches!(c, "\"" | "'" | "\u{60}") {
            match quote {
                Some((delimiter, left)) if delimiter == c => {
                    if left < index && index < i {
                        quoted = Some((left + 1, i - 1));
                        break;
                    }
                    quote = None;
                }
                None => quote = Some((c, i)),
                _ => {}
            }
        }
    }
    let (first, mut last) = quoted.unwrap_or_else(|| {
        // Query strings use '=' even though a shell assignment separates words.
        let (left, right) = bounds(screen, index, Unit::Url);
        if right - left < 8192 {
            let whole = text(screen, (left, right));
            if let Some((path, _)) = whole.split_once(['?', '#'])
                && !path.contains('=')
                && path.contains(['.', '/'])
            {
                return (left, right);
            }
            for start in left..=index {
                if (start == left || screen.cells[start - 1].text == "=")
                    && matches!(screen.cells[start].text.as_str(), "h" | "f")
                {
                    let prefix = text(screen, (start, right.min(start + 7)));
                    if ["https://", "http://", "file://"]
                        .iter()
                        .any(|s| prefix.starts_with(s))
                    {
                        return (start, right);
                    }
                }
            }
        }
        bounds(screen, index, Unit::Word)
    });
    if quoted.is_none() {
        last = trim_punctuation(screen, first..last + 1).end - 1;
    }
    if last - first > 8192 || index > last {
        return None;
    }
    let token = text(screen, (first, last));
    if !token.contains(['.', '/', ':'])
        && !matches!(
            token.as_str(),
            "Makefile" | "Dockerfile" | "README" | "LICENSE" | "AGENTS"
        )
    {
        return None;
    }
    let target = with_directory(screen, first, Link::parse(&token)?);
    Some((one_span(first..last + 1), target))
}

fn trim_punctuation(screen: &Screen, mut range: Range<usize>) -> Range<usize> {
    while range.len() > 1
        && matches!(
            screen.cells[range.end - 1].text.as_str(),
            "." | ":" | "!" | "?"
        )
    {
        range.end -= 1;
    }
    range
}

struct Line {
    cells: Range<usize>,
    content: Range<usize>,
}

impl Line {
    fn at(screen: &Screen, index: usize) -> Option<Self> {
        screen.cells.get(index)?;
        let (start, last) = bounds(screen, index, Unit::Line);
        let blank = |i: usize| {
            let cell = &screen.cells[i];
            !cell.spacer && cell.text.trim().is_empty()
        };
        let first = (start..=last).find(|&i| !blank(i))?;
        let end = (first..=last).rfind(|&i| !blank(i))? + 1;
        Some(Self {
            cells: start..last + 1,
            content: first..end,
        })
    }

    fn edge(&self, screen: &Screen, index: usize) -> Range<usize> {
        let cells = &screen.cells;
        if cells[index].bold {
            // Codex renders inline code and local Markdown destinations in
            // bold, including any spaces in the filename.
            let styled = |i: usize| cells[i].bold || cells[i].spacer;
            let start = (self.content.start..index)
                .rev()
                .take_while(|&i| styled(i))
                .last()
                .unwrap_or(index);
            let end = (index + 1..self.content.end)
                .take_while(|&i| styled(i))
                .last()
                .unwrap_or(index);
            start..end + 1
        } else {
            let (start, end) = bounds(screen, index, Unit::Url);
            start..end + 1
        }
    }
}

// A hard line break carries no continuation metadata. Require the paragraph's
// indentation and a plausible split inside a token at the two content edges.
fn bridge(screen: &Screen, left: &Line, right: &Line) -> Option<(Range<usize>, Range<usize>)> {
    let cells = &screen.cells;
    let start = left.content.start;
    let end = left.content.end;
    let next = right.content.start;
    let hanging = matches!(cells[start].text.as_str(), "•" | "-" | "*")
        && start + 1 < end
        && cells[start + 1].text == " ";
    let indent = next - right.cells.start;
    let expected_indent = start - left.cells.start + if hanging { 2 } else { 0 };
    if indent == 0 || indent != expected_indent {
        return None;
    }

    let styled = cells[end - 1].bold && cells[next].bold;
    let gap = left.cells.end - end;
    let split = matches!(cells[end - 1].text.as_str(), "/" | "-");
    if cells[end - 1].bold != cells[next].bold || !(split || styled && gap <= 1) {
        return None;
    }
    if !cells[next]
        .text
        .starts_with(|c: char| c.is_alphanumeric() || "._%".contains(c))
    {
        return None;
    }
    let first = left.edge(screen, end - 1);
    let second = right.edge(screen, next);
    if first.len() == 1 {
        return None;
    }
    let suffix = text(screen, (second.start, second.end - 1));
    if suffix.starts_with("./") || suffix.starts_with("../") || suffix.contains("://") {
        return None;
    }
    if !split {
        let prefix = text(screen, (first.start, first.end - 1));
        if prefix.contains(char::is_whitespace)
            || prefix.contains([':', '?', '#'])
            || looks_like_filename(prefix.rsplit('/').next()?)
        {
            return None;
        }
    }
    Some((first, second))
}

fn wrapped(screen: &Screen, index: usize) -> Option<Hit> {
    let mut line = Line::at(screen, index)?;
    if !line.content.contains(&index) {
        return None;
    }
    let mut fragment = line.edge(screen, line.content.end - 1);
    if line.edge(screen, line.content.start).contains(&index) {
        // Find the start when the pointer is over a continuation row.
        for _ in 0..MAX_WRAPPED_FRAGMENTS {
            let Some(previous) = line
                .cells
                .start
                .checked_sub(1)
                .and_then(|i| Line::at(screen, i))
            else {
                break;
            };
            let Some((before, _)) = bridge(screen, &previous, &line) else {
                break;
            };
            let at_start = before.start == previous.content.start;
            line = previous;
            fragment = before;
            if !at_start {
                break;
            }
        }
    } else if !fragment.contains(&index) {
        return None;
    }
    let mut spans = vec![fragment];
    let mut margin_splits = Vec::new();
    while let Some(next) = Line::at(screen, line.cells.end) {
        let Some((before, continuation)) = bridge(screen, &line, &next) else {
            break;
        };
        if spans.len() == MAX_WRAPPED_FRAGMENTS {
            return None;
        }
        // Text renderers can reserve a column or two at the right margin.
        let remaining = line.cells.end - before.end;
        margin_splits.push(continuation.len() > remaining.saturating_sub(2));
        let complete_line = continuation.end == next.content.end;
        spans.push(continuation);
        line = next;
        if !complete_line {
            break;
        }
    }
    if spans.len() < 2 {
        return None;
    }

    let start = spans[0].start;
    let styled = screen.cells[start].bold;
    if !styled {
        let last = spans.last_mut()?;
        *last = trim_punctuation(screen, last.clone());
    }
    let origin = directory(screen, start);
    let end = spans.last()?.end;
    if !spans.iter().any(|span| span.contains(&index))
        || spans.iter().map(Range::len).sum::<usize>() > 8192
        || screen.links.iter().any(|link| {
            spans
                .iter()
                .any(|span| span.start < link.end && link.start < span.end)
        })
        || screen.directories.iter().any(|row| {
            row.start > start && row.start < end && Some(row.directory.as_path()) != origin
        })
    {
        return None;
    }

    let parts: Vec<_> = spans
        .iter()
        .map(|span| text(screen, (span.start, span.end - 1)))
        .collect();
    let token = parts.concat();
    let link = Link::parse(&token)?;
    if let Link::File(file) = &link {
        // A directory followed by prose is a common independent row pair.
        // Require a recognizable leaf before claiming a reconstructed path.
        let name = file.location.path.file_name()?.to_str()?;
        if token.ends_with('/') || !styled && !token.contains('/') || !looks_like_filename(name) {
            return None;
        }
    }
    if !styled && !has_wrap_evidence(&parts, &margin_splits, &link) {
        return None;
    }
    Some((spans, with_directory(screen, start, link)))
}

fn has_wrap_evidence(parts: &[String], margin_splits: &[bool], link: &Link) -> bool {
    let nested_path = |part: &str| {
        part.split(['?', '#'])
            .next()
            .is_some_and(|path| path.trim_end_matches('/').contains('/'))
    };
    parts
        .windows(2)
        .zip(margin_splits)
        .enumerate()
        .all(|(index, (pair, &at_margin))| {
            let left = pair[0].as_str();
            let right = pair[1].as_str();
            if matches!(link, Link::File(_)) {
                // A nested directory on both sides identifies a path even
                // after widening. Accepted directory rows carry that context
                // forward to the filename.
                return at_margin
                    || left.ends_with('/')
                        && nested_path(left)
                        && (nested_path(right) || index > 0);
            }
            let query = right.split('#').next().unwrap_or(right);
            let query_pair = query
                .split_once('?')
                .and_then(|(_, query)| query.split_once('='))
                .is_some_and(|(key, _)| !key.is_empty());
            let in_word_hyphen = left
                .strip_suffix('-')
                .and_then(|word| word.chars().next_back())
                .is_some_and(char::is_alphanumeric)
                && right.starts_with(char::is_alphanumeric);
            // A word following a slash can be prose even at the margin.
            query_pair
                || at_margin
                    && (in_word_hyphen
                        || right.contains(['/', '?', '#'])
                        || right.contains('.') && looks_like_filename(right))
        })
}

fn looks_like_filename(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, ext)| {
        !ext.is_empty() && ext.chars().all(|c| c.is_alphanumeric() || c == '_')
    }) || matches!(
        name,
        "Makefile" | "Dockerfile" | "README" | "LICENSE" | "AGENTS"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use tuty_protocol::{Size, Status};
    use tuty_terminal::Terminal;

    #[test]
    fn click_maps_wrapped_wide_paths_quoted_spaces_and_explicit_links() {
        let mut term = Terminal::new(Size {
            columns: 12,
            rows: 6,
            ..Size::default()
        });
        term.advance(
            "  src/界.rs:42:9:\r\n\"a test.md\"\r\n\x1b]8;;https://example.com\x07docs\x1b]8;;\x07"
                .as_bytes(),
        );
        let screen = Screen::from(term.screen(0, Status::Running));
        let file = |index| {
            let Some((_, tuty_editor::Link::File(file))) = at(&screen, index) else {
                panic!()
            };
            file.location
        };
        assert_eq!(file(7).path.to_str(), Some("src/界.rs"));
        assert_eq!(file(14).position, Some((42, 9)));
        assert_eq!(file(27).path.to_str(), Some("a test.md"));
        assert!(matches!(
            at(&screen, 36),
            Some((_, tuty_editor::Link::Web(_)))
        ));
        assert!(at(&screen, 0).is_none());
    }

    #[test]
    fn unquoted_web_links_keep_query_parameters_across_soft_wraps() {
        let url = "https://example.org/search?q=rust&lang=en";
        let mut term = Terminal::new(Size {
            columns: 20,
            rows: 7,
            ..Size::default()
        });
        term.advance(format!("URL: {url}.\r\nurl={url}").as_bytes());
        let screen = Screen::from(term.screen(0, Status::Running));
        for start in [5, 64] {
            for index in start..start + url.len() {
                let Some((range, tuty_editor::Link::Web(found))) = at(&screen, index) else {
                    panic!("no URL at cell {index}")
                };
                assert_eq!(found, url);
                assert_eq!(range, one_span(start..start + url.len()));
            }
        }
        assert!(at(&screen, 63).is_none());
    }

    #[test]
    fn codex_hard_wrapped_prose_opens_the_same_source_from_both_fragments() {
        let mut term = Terminal::new(Size {
            columns: 133,
            rows: 4,
            ..Size::default()
        });
        term.advance(concat!(
            "• Проверяю перенос на пути к самому обработчику ⌘‑клика в Tuty — ",
            "/Users/andrey/Projects/tuty/crates/tuty-app/src/terminal/\r\n",
            "  selection.rs:87. Важно, чтобы клик по имени файла и по началу пути открывал одну и ту же строку."
        ).as_bytes());
        let screen = Screen::from(term.screen(0, Status::Running));
        let spans = [65..122, 135..150];
        for index in spans.iter().cloned().flatten() {
            let Some((highlight, tuty_editor::Link::File(file))) = at(&screen, index) else {
                panic!("no file link at cell {index}");
            };
            assert_eq!(highlight, spans);
            assert_eq!(
                file.location.path.to_str(),
                Some("/Users/andrey/Projects/tuty/crates/tuty-app/src/terminal/selection.rs")
            );
            assert_eq!(file.location.position, Some((87, 1)));
        }
        for index in [62, 122, 133, 134, 150, 152] {
            assert!(at(&screen, index).is_none());
        }
    }

    #[test]
    fn codex_hard_wrapped_styled_paths_keep_spaces_and_all_rows() {
        let mut term = Terminal::new(Size {
            columns: 44,
            rows: 8,
            ..Size::default()
        });
        term.advance(
            concat!(
                "• Open HTML report (\x1b[1m/tmp/project/output/\x1b[0m\r\n",
                "  \x1b[1mbrowser/terminal-links/wrapped-\x1b[0m\r\n",
                "  \x1b[1mreport.html?mode=all#intro\x1b[0m)\r\n",
                "\r\n",
                "  Open URL with spaces (\x1b[1m/tmp/project/output/\x1b[0m\r\n",
                "  \x1b[1mpath with spaces/wrapped report.html\x1b[0m)"
            )
            .as_bytes(),
        );
        let screen = Screen::from(term.screen(0, Status::Running));
        for (spans, expected) in [
            (
                vec![20..40, 46..77, 90..116],
                "/tmp/project/output/browser/terminal-links/wrapped-report.html",
            ),
            (
                vec![200..220, 222..258],
                "/tmp/project/output/path with spaces/wrapped report.html",
            ),
        ] {
            for index in spans.iter().cloned().flatten() {
                let Some((highlight, tuty_editor::Link::File(file))) = at(&screen, index) else {
                    panic!("no file link at cell {index}");
                };
                assert_eq!(highlight, spans);
                assert_eq!(file.location.path.to_str(), Some(expected));
                assert!(file.is_html());
            }
        }
    }

    #[test]
    fn wrapped_links_preserve_markdown_source_anchors_and_web_queries() {
        let mut term = Terminal::new(Size {
            columns: 64,
            rows: 8,
            ..Size::default()
        });
        term.advance(
            concat!(
                "  • A markdown document (\x1b[1m/tmp/project/output/notes/markdown-\x1b[0m\r\n",
                "    \x1b[1mguide.markdown#L42-L46\x1b[0m)\r\n",
                "\r\n",
                "• Web results are available at https://example.org/a/long/path/\r\n",
                "  search?q=rust&lang=en#intro. More text\r\n",
                "\r\n",
                "  \x1b[1mlongfilenamewithoutseparatorsoranythingelseabcdefghijklmnopqrs\x1b[0m\r\n",
                "  \x1b[1mtuv.html\x1b[0m."
            )
            .as_bytes(),
        );
        let screen = Screen::from(term.screen(0, Status::Running));
        for index in [28, 73] {
            let Some((_, Link::File(file))) = at(&screen, index) else {
                panic!("no Markdown source link at cell {index}");
            };
            assert_eq!(
                file.location.path.to_str(),
                Some("/tmp/project/output/notes/markdown-guide.markdown")
            );
            assert_eq!(file.location.position, Some((42, 1)));
        }
        for index in [224, 259] {
            let Some((_, Link::Web(url))) = at(&screen, index) else {
                panic!("no web link at cell {index}");
            };
            assert_eq!(
                url,
                "https://example.org/a/long/path/search?q=rust&lang=en#intro"
            );
        }
        for index in [386, 453] {
            let Some((_, Link::File(file))) = at(&screen, index) else {
                panic!("no HTML link at cell {index}");
            };
            assert_eq!(
                file.location.path.to_str(),
                Some("longfilenamewithoutseparatorsoranythingelseabcdefghijklmnopqrstuv.html")
            );
        }
    }

    #[test]
    fn hard_lines_with_independent_targets_or_prose_stay_separate() {
        let mut term = Terminal::new(Size {
            columns: 48,
            rows: 11,
            ..Size::default()
        });
        term.advance(
            concat!(
                "• A short directory /tmp/\r\n",
                "  separate.html\r\n",
                "• A long path to an output folder is /tmp/out/\r\n",
                "  a separate sentence follows.\r\n",
                "• A long path to an output folder is /tmp/out/\r\n",
                "  /another/file.html\r\n",
                "• A long path to an output folder is /tmp/out/\r\n",
                "  \x1b]8;;https://example.org/full\x07separate.html\x1b]8;;\x07\r\n",
                "• A custom target is custom://example.org/path/\r\n",
                "  reject.html\r\n",
                "• Another independent log line"
            )
            .as_bytes(),
        );
        let screen = Screen::from(term.screen(0, Status::Running));
        for (index, expected) in [
            (50, "separate.html"),
            (242, "/another/file.html"),
            (434, "reject.html"),
        ] {
            let Some((spans, Link::File(file))) = at(&screen, index) else {
                panic!("no independent file link at cell {index}");
            };
            assert_eq!(spans.len(), 1);
            assert_eq!(file.location.path.to_str(), Some(expected));
        }
        assert!(at(&screen, 146).is_none());
        assert!(at(&screen, 405).is_none());
        let Some((spans, Link::Web(url))) = at(&screen, 338) else {
            panic!("no explicit web link");
        };
        assert_eq!(url, "https://example.org/full");
        assert_eq!(spans, one_span(338..351));
    }

    #[test]
    fn prose_after_a_short_web_link_does_not_extend_it() {
        for (columns, text, span) in [
            (
                44,
                "• Visit our website at https://example.org/\r\n  to learn more about the project.",
                23..43,
            ),
            (80, "• See https://example.org/\r\n  Next steps here", 6..26),
        ] {
            let mut term = Terminal::new(Size {
                columns,
                rows: 4,
                ..Size::default()
            });
            term.advance(text.as_bytes());
            let screen = Screen::from(term.screen(0, Status::Running));
            let Some((spans, Link::Web(url))) = at(&screen, span.start) else {
                panic!("no web link at {columns} columns");
            };
            assert_eq!(url, "https://example.org/", "{columns} columns");
            assert_eq!(spans, one_span(span));
            assert!(at(&screen, usize::from(columns) + 2).is_none());
        }
    }

    #[test]
    fn a_filename_in_prose_after_a_short_directory_is_independent() {
        let mut term = Terminal::new(Size {
            columns: 80,
            rows: 4,
            ..Size::default()
        });
        term.advance("• A short directory /tmp/\r\n  separate.html is independent".as_bytes());
        let screen = Screen::from(term.screen(0, Status::Running));
        for (span, expected) in [(20..25, "/tmp/"), (82..95, "separate.html")] {
            let Some((spans, Link::File(file))) = at(&screen, span.start) else {
                panic!("no file link at cell {}", span.start);
            };
            assert_eq!(file.location.path.to_str(), Some(expected));
            assert_eq!(spans, one_span(span));
        }
    }

    #[test]
    fn codex_multiline_path_survives_widening() {
        for columns in [44, 100] {
            let mut term = Terminal::new(Size {
                columns,
                rows: 5,
                ..Size::default()
            });
            term.advance(
                concat!(
                    "  • The HTML report is available at /tmp/\r\n",
                    "    project/output/browser/terminal-links/\r\n",
                    "    wrapped-report.html?mode=all#intro as\r\n",
                    "    requested."
                )
                .as_bytes(),
            );
            let screen = Screen::from(term.screen(0, Status::Running));
            let columns = usize::from(columns);
            let spans = [
                36..41,
                columns + 4..columns + 42,
                2 * columns + 4..2 * columns + 38,
            ];
            for index in spans.iter().cloned().flatten() {
                let Some((highlight, Link::File(file))) = at(&screen, index) else {
                    panic!("no HTML link at {columns} columns, cell {index}");
                };
                assert_eq!(
                    file.location.path.to_str(),
                    Some("/tmp/project/output/browser/terminal-links/wrapped-report.html"),
                    "{columns} columns, cell {index}"
                );
                assert_eq!(highlight, spans);
            }
        }
    }

    #[test]
    fn codex_two_fragment_nested_path_survives_widening() {
        let mut term = Terminal::new(Size {
            columns: 64,
            rows: 4,
            ..Size::default()
        });
        term.advance(
            concat!(
                "  • The HTML report is available at /tmp/project/output/browser/\r\n",
                "    terminal-links/wrapped-report.html?mode=all#intro as"
            )
            .as_bytes(),
        );
        for columns in [64, 120] {
            term.resize(Size {
                columns,
                rows: 4,
                ..Size::default()
            });
            let screen = Screen::from(term.screen(0, Status::Running));
            let columns = usize::from(columns);
            let spans = [36..64, columns + 4..columns + 53];
            for index in spans.iter().cloned().flatten() {
                let Some((highlight, Link::File(file))) = at(&screen, index) else {
                    panic!("no HTML link at {columns} columns, cell {index}");
                };
                assert_eq!(
                    file.location.path.to_str(),
                    Some("/tmp/project/output/browser/terminal-links/wrapped-report.html"),
                    "{columns} columns, cell {index}"
                );
                assert_eq!(highlight, spans);
            }
        }
    }

    #[test]
    fn wrapped_web_query_survives_widening() {
        let mut term = Terminal::new(Size {
            columns: 64,
            rows: 4,
            ..Size::default()
        });
        term.advance(
            concat!(
                "• Web results are available at https://example.org/a/long/path/\r\n",
                "  search?q=rust&lang=en#intro. More text"
            )
            .as_bytes(),
        );
        term.resize(Size {
            columns: 100,
            rows: 4,
            ..Size::default()
        });
        let screen = Screen::from(term.screen(0, Status::Running));
        let spans = [31..63, 102..129];
        for index in spans.iter().cloned().flatten() {
            let Some((highlight, Link::Web(url))) = at(&screen, index) else {
                panic!("no web link at cell {index}");
            };
            assert_eq!(
                url,
                "https://example.org/a/long/path/search?q=rust&lang=en#intro"
            );
            assert_eq!(highlight, spans);
        }
    }

    #[test]
    fn wrapped_web_path_preserves_a_hyphenated_word_at_the_margin() {
        let mut term = Terminal::new(Size {
            columns: 44,
            rows: 4,
            ..Size::default()
        });
        term.advance("• The report is at https://example.org/new-\r\n  report".as_bytes());
        let screen = Screen::from(term.screen(0, Status::Running));
        let spans = [19..43, 46..52];
        for index in spans.iter().cloned().flatten() {
            let Some((highlight, Link::Web(url))) = at(&screen, index) else {
                panic!("no web link at cell {index}");
            };
            assert_eq!(url, "https://example.org/new-report");
            assert_eq!(highlight, spans);
        }
    }
}
