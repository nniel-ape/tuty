//! Quick Open and project text search. Each query owns its background work.
use super::{Document, Editor, Target, name, navigation::Visit};
use globset::{GlobBuilder, GlobMatcher};
use gpui_kit::{
    assets::IconName,
    component::{
        ActiveTheme, Sizable,
        button::{Button, ButtonVariants},
        input::{Input, InputEvent, InputState, Position, Rope, RopeExt},
    },
    prelude::FluentBuilder,
    *,
};
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{self, Read as _},
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tuty_extension::FileLocation;

const LIMIT: usize = 300;
const MAX_DISK_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Clone, Copy, Default)]
struct Options {
    case_sensitive: bool,
    whole_word: bool,
}

pub(super) struct Picker {
    input: Entity<InputState>,
    filter: Option<Entity<InputState>>,
    options: Options,
    query: Option<TextQuery>,
    results: Vec<Hit>,
    selected: usize,
    scroll: UniformListScrollHandle,
    _changes: Vec<Subscription>,
    search: Option<Search>,
    feedback: String,
}

struct Search {
    cancelled: Arc<AtomicBool>,
    _task: Task<()>,
}
impl Drop for Search {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

struct Hit {
    location: FileLocation,
    label: String,
    highlight: Option<Range<usize>>,
    live: bool,
    detail: String,
    score: usize,
}

fn rank(path: &str, query: &str) -> Option<usize> {
    let file = path.rsplit('/').next()?;
    if file.starts_with(query) {
        return Some(file.len());
    }
    let mut chars = path.chars();
    let mut cost = 100 + path.len();
    for q in query.chars() {
        cost += chars.position(|c| c == q)? * 2;
    }
    Some(cost)
}

fn files(root: &Path, excluded: &[PathBuf]) -> ignore::Walk {
    let excluded = excluded.to_vec();
    ignore::WalkBuilder::new(root)
        .hidden(false)
        .filter_entry(move |e| {
            !matches!(
                e.file_name().to_str(),
                Some(".git" | "node_modules" | "target" | ".DS_Store")
            ) && !excluded.iter().any(|prefix| e.path().starts_with(prefix))
        })
        .sort_by_file_path(|a, b| a.cmp(b))
        .build()
}

fn file_hit(root: &Path, path: PathBuf, score: usize) -> Hit {
    Hit {
        label: name(&path),
        highlight: None,
        live: false,
        detail: path
            .strip_prefix(root)
            .unwrap_or(&path)
            .display()
            .to_string(),
        location: path.into(),
        score,
    }
}

fn quick_open(
    root: &Path,
    query: &str,
    recent: Vec<(PathBuf, bool)>,
    excluded: &[PathBuf],
    cancelled: &AtomicBool,
) -> (Vec<Hit>, String) {
    let query = query.to_lowercase();
    let mut hits = vec![];
    let mut seen = HashSet::new();
    if query.is_empty() {
        hits.extend(
            recent
                .into_iter()
                .filter(|(path, live)| *live || path.is_file())
                .filter(|(path, _)| !excluded.iter().any(|prefix| path.starts_with(prefix)))
                .filter(|(path, _)| seen.insert(path.clone()))
                .map(|(path, _)| file_hit(root, path, 0)),
        );
    }
    for entry in files(root, excluded) {
        if cancelled.load(Ordering::Relaxed) {
            break;
        }
        let Ok(entry) = entry else { continue };
        if !entry.file_type().is_some_and(|kind| kind.is_file()) {
            continue;
        }
        let path = entry.into_path();
        if query.is_empty() && seen.contains(&path) {
            continue;
        }
        let relative = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .display()
            .to_string();
        if let Some(score) = rank(&relative.to_lowercase(), &query) {
            hits.push(file_hit(root, path, score));
        }
        if query.is_empty() && hits.len() == LIMIT {
            break;
        }
        if hits.len() == LIMIT * 2 {
            hits.sort_by_key(|hit| hit.score);
            hits.truncate(LIMIT);
        }
    }
    if !query.is_empty() {
        hits.sort_by_key(|hit| hit.score);
    }
    hits.truncate(LIMIT);
    let status = result_count(hits.len());
    (hits, status)
}

fn result_count(count: usize) -> String {
    match count {
        LIMIT => format!("First {LIMIT} results"),
        0 => "No matches".into(),
        count => format!("{count} found"),
    }
}

struct TextQuery {
    pattern: regex::Regex,
    filter: Option<GlobMatcher>,
    basename_filter: bool,
}

impl TextQuery {
    fn new(text: &str, filter: &str, options: Options) -> Result<Self, String> {
        let literal = regex::escape(text);
        let expression = if options.whole_word {
            format!(r"\b{{start-half}}{literal}\b{{end-half}}")
        } else {
            literal
        };
        let pattern = regex::RegexBuilder::new(&expression)
            .case_insensitive(!options.case_sensitive)
            .build()
            .map_err(|error| error.to_string())?;
        let filter = filter.trim();
        let basename_filter = !filter.contains('/');
        let filter = if filter.is_empty() {
            None
        } else {
            Some(
                GlobBuilder::new(filter)
                    .literal_separator(true)
                    .build()
                    .map_err(|_| format!("Invalid file filter: {filter}"))?
                    .compile_matcher(),
            )
        };
        Ok(Self {
            pattern,
            filter,
            basename_filter,
        })
    }

    fn includes(&self, relative: &Path) -> bool {
        let path = if self.basename_filter {
            relative.file_name().map(Path::new).unwrap_or(relative)
        } else {
            relative
        };
        self.filter
            .as_ref()
            .is_none_or(|filter| filter.is_match(path))
    }

    fn matches_at(&self, source: &Rope, row: usize, column: usize) -> bool {
        if row >= source.lines_len() {
            return false;
        }
        let line = source.slice_line(row).to_string();
        line.char_indices().nth(column).is_some_and(|(offset, _)| {
            self.pattern
                .find_at(&line, offset)
                .is_some_and(|found| found.start() == offset)
        })
    }

    fn scan(
        &self,
        source: &str,
        root: &Path,
        path: &Path,
        live: bool,
        hits: &mut Vec<Hit>,
        cancelled: &AtomicBool,
    ) {
        let relative = path.strip_prefix(root).unwrap_or(path).display();
        let source = if live {
            source
        } else {
            source.strip_prefix('\u{feff}').unwrap_or(source)
        };
        for (index, line) in source.lines().enumerate() {
            if hits.len() == LIMIT || cancelled.load(Ordering::Relaxed) {
                break;
            }
            // Advance column counts from the previous match so dense lines stay linear.
            let (mut offset, mut column) = (0, 1);
            for found in self.pattern.find_iter(line) {
                let left = &line[..found.start()];
                column += line[offset..found.start()].chars().count();
                offset = found.start();
                let start = left
                    .char_indices()
                    .rev()
                    .nth(37)
                    .map_or(0, |(start, _)| start);
                let end = line[start..]
                    .char_indices()
                    .nth(180)
                    .map_or(line.len(), |(end, _)| start + end);
                hits.push(Hit {
                    location: FileLocation {
                        path: path.to_path_buf(),
                        directory: None,
                        position: Some((index + 1, column)),
                    },
                    label: line[start..end].to_owned(),
                    highlight: Some(found.start() - start..found.end().min(end) - start),
                    live,
                    detail: format!("{relative}:{}:{column}", index + 1),
                    score: 0,
                });
                if hits.len() == LIMIT {
                    break;
                }
            }
        }
    }
}

fn search_text(
    root: &Path,
    query: &TextQuery,
    mut buffers: HashMap<PathBuf, Rope>,
    excluded: &[PathBuf],
    cancelled: &AtomicBool,
) -> (Vec<Hit>, String) {
    let mut hits = Vec::new();
    let (mut oversized, mut skipped) = (0, 0);
    buffers.retain(|path, _| !excluded.iter().any(|prefix| path.starts_with(prefix)));
    for entry in files(root, excluded) {
        if hits.len() == LIMIT || cancelled.load(Ordering::Relaxed) {
            break;
        }
        let Ok(entry) = entry else {
            skipped += 1;
            continue;
        };
        if !entry.file_type().is_some_and(|kind| kind.is_file()) {
            continue;
        }
        let path = entry.into_path();
        if !query.includes(path.strip_prefix(root).unwrap_or(&path)) {
            continue;
        }
        if let Some(rope) = buffers.remove(&path) {
            query.scan(&rope.to_string(), root, &path, true, &mut hits, cancelled);
            continue;
        }
        match disk_text(&path) {
            Ok(Some(source)) => query.scan(&source, root, &path, false, &mut hits, cancelled),
            Ok(None) => oversized += 1,
            Err(_) => skipped += 1,
        }
    }
    let mut remaining: Vec<_> = buffers.into_iter().collect();
    remaining.sort_unstable_by(|(left, _), (right, _)| left.cmp(right));
    for (path, rope) in remaining {
        if hits.len() == LIMIT || cancelled.load(Ordering::Relaxed) {
            break;
        }
        if query.includes(path.strip_prefix(root).unwrap_or(&path)) {
            query.scan(&rope.to_string(), root, &path, true, &mut hits, cancelled);
        }
    }
    let mut status = result_count(hits.len());
    if oversized > 0 {
        status.push_str(&format!(" · {oversized} skipped (over 4 MiB)"));
    }
    if skipped > 0 {
        status.push_str(&format!(" · {skipped} unreadable or binary"));
    }
    (hits, status)
}

fn disk_text(path: &Path) -> io::Result<Option<String>> {
    let file = File::open(path)?;
    if file.metadata()?.len() > MAX_DISK_BYTES {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    file.take(MAX_DISK_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_DISK_BYTES {
        return Ok(None);
    }
    if bytes.contains(&0) {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

impl Editor {
    pub(super) fn show_picker(&mut self, text: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss_document_switcher();
        if self
            .project
            .picker
            .as_ref()
            .is_some_and(|picker| picker.filter.is_some() == text)
        {
            self.finish_picker(None, window, cx);
            return;
        }
        self.remember_picker();
        if text && let Some(picker) = self.project.previous_search.take() {
            cx.focus_view(&picker.input, window);
            picker
                .input
                .update(cx, |input, cx| input.select_all(window, cx));
            let paused = picker.feedback == "Searching…";
            self.project.picker = Some(picker);
            if paused {
                self.search(cx);
            }
            cx.notify();
            return;
        }
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(if text {
                "Find text in project"
            } else {
                "Find files by name or path"
            })
        });
        let filter =
            text.then(|| cx.new(|cx| InputState::new(window, cx).placeholder("Files, e.g. *.rs")));
        let changes = std::iter::once(&input)
            .chain(&filter)
            .map(|field| {
                cx.subscribe(field, |view, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        view.search(cx);
                    }
                })
            })
            .collect();
        cx.focus_view(&input, window);
        self.project.picker = Some(Picker {
            input,
            filter,
            options: Options::default(),
            query: None,
            results: vec![],
            selected: 0,
            scroll: UniformListScrollHandle::new(),
            _changes: changes,
            search: None,
            feedback: String::new(),
        });
        self.search(cx);
    }

    pub(super) fn search(&mut self, cx: &mut Context<Self>) {
        let Some(picker) = &mut self.project.picker else {
            return;
        };
        picker.selected = 0;
        picker.results.clear();
        picker.query = None;
        picker.search = None;
        let query = picker.input.read(cx).value().to_string();
        let text_spec = picker
            .filter
            .as_ref()
            .map(|field| (field.read(cx).value().to_string(), picker.options));
        cx.notify();
        if text_spec.is_some() && query.is_empty() {
            picker.feedback.clear();
            return;
        }
        picker.feedback = "Searching…".into();
        let cancelled = Arc::new(AtomicBool::new(false));
        let flag = cancelled.clone();
        let task = cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(100))
                .await;
            let Ok((root, excluded, buffers, recent)) = view.read_with(cx, |view, _| {
                let buffers = if text_spec.is_some() {
                    view.documents
                        .iter()
                        .filter_map(Document::buffer)
                        .filter(|b| b.dirty && b.source.path.starts_with(&view.root))
                        .map(|b| (b.source.path.clone(), b.committed.clone()))
                        .collect()
                } else {
                    HashMap::new()
                };
                (
                    view.root.clone(),
                    view.project.excluded.clone(),
                    buffers,
                    if text_spec.is_none() && query.is_empty() {
                        view.tab_state
                            .recent_files
                            .iter()
                            .map(|path| {
                                (
                                    path.clone(),
                                    view.documents.iter().any(|doc| doc.path() == path),
                                )
                            })
                            .collect()
                    } else {
                        Vec::new()
                    },
                )
            }) else {
                return;
            };
            let (hits, feedback, text_query) = cx
                .background_executor()
                .spawn(async move {
                    match text_spec {
                        None => {
                            let (hits, feedback) =
                                quick_open(&root, &query, recent, &excluded, &flag);
                            (hits, feedback, None)
                        }
                        Some((filter, options)) => match TextQuery::new(&query, &filter, options) {
                            Ok(query) => {
                                let (hits, feedback) =
                                    search_text(&root, &query, buffers, &excluded, &flag);
                                (hits, feedback, Some(query))
                            }
                            Err(error) => (vec![], error, None),
                        },
                    }
                })
                .await;
            let _ = view.update(cx, |view, cx| {
                if let Some(picker) = &mut view.project.picker {
                    picker.results = hits;
                    picker.query = text_query;
                    picker.feedback = feedback;
                    picker.scroll.scroll_to_item(0, ScrollStrategy::Top);
                    picker.search = None;
                    cx.notify();
                }
            });
        });
        picker.search = Some(Search {
            cancelled,
            _task: task,
        });
    }

    pub(super) fn remember_picker(&mut self) {
        if let Some(mut picker) = self.project.picker.take()
            && picker.filter.is_some()
        {
            picker.search = None;
            self.project.previous_search = Some(picker);
        }
    }

    fn finish_picker(&mut self, index: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(picker) = &mut self.project.picker else {
            return;
        };
        let hit = index.and_then(|index| {
            let hit = picker.results.get(index)?;
            picker.selected = index;
            Some((hit.location.clone(), hit.live))
        });
        if let Some((location, true)) = &hit
            && let Some((line, column)) = location.position
            && !self
                .documents
                .iter()
                .find(|doc| doc.path() == location.path)
                .and_then(Document::buffer)
                .zip(picker.query.as_ref())
                .is_some_and(|(buffer, query)| {
                    query.matches_at(&buffer.committed, line - 1, column - 1)
                })
        {
            picker.feedback = "Search result is out of date. Refresh search.".into();
            cx.notify();
            return;
        }
        self.remember_picker();
        self.focus_handle(cx).focus(window, cx);
        if let Some((location, live)) = hit {
            if live {
                let target = location.position.map(|(line, column)| {
                    Target::Stored(Position::new((line - 1) as u32, (column - 1) as u32))
                });
                self.open_at(location, target, Visit::Open, window, cx);
            } else {
                self.open(location, window, cx);
            }
        }
        cx.notify();
    }

    fn toggle_search_option(&mut self, case: bool, cx: &mut Context<Self>) {
        if let Some(picker) = &mut self.project.picker {
            let option = if case {
                &mut picker.options.case_sensitive
            } else {
                &mut picker.options.whole_word
            };
            *option = !*option;
            self.search(cx);
        }
    }

    pub(super) fn picker(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let picker = self.project.picker.as_ref()?;
        let theme = cx.theme();
        let count = picker.results.len();
        let body = div()
            .w(px(580.))
            .max_w_full()
            .max_h_full()
            .flex()
            .flex_col()
            .rounded_lg()
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .shadow_lg()
            .border_1()
            .border_color(theme.border)
            .overflow_hidden()
            .on_mouse_down_out(cx.listener(|v, _, w, cx| v.finish_picker(None, w, cx)))
            .capture_key_down(cx.listener(|v, e: &KeyDownEvent, w, cx| {
                let Some(p) = &mut v.project.picker else {
                    return;
                };
                let selected = p.selected;
                match e.keystroke.key.as_str() {
                    "escape" => v.finish_picker(None, w, cx),
                    "enter" if !p.results.is_empty() => v.finish_picker(Some(selected), w, cx),
                    "up" | "down" if !p.results.is_empty() => {
                        let len = p.results.len();
                        let delta = if e.keystroke.key == "up" { len - 1 } else { 1 };
                        p.selected = (selected + delta) % len;
                        p.scroll.scroll_to_item(p.selected, ScrollStrategy::Nearest);
                        cx.notify();
                    }
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .child(
                div().p_2().child(
                    Input::new(&picker.input)
                        .appearance(false)
                        .aria_label("Search query"),
                ),
            )
            .children(picker.filter.as_ref().map(|filter| {
                div()
                    .px_2()
                    .pb_2()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(130.))
                            .child(Input::new(filter).aria_label("File filter")),
                    )
                    .children(
                        [
                            (true, "Case Sensitive", picker.options.case_sensitive),
                            (false, "Whole Word", picker.options.whole_word),
                        ]
                        .map(|(case, label, active)| {
                            Button::new(label)
                                .small()
                                .label(label)
                                .map(|button| {
                                    if active {
                                        button.primary()
                                    } else {
                                        button.ghost()
                                    }
                                })
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    view.toggle_search_option(case, cx)
                                }))
                        }),
                    )
                    .child(
                        Button::new("editor-refresh-search")
                            .small()
                            .ghost()
                            .icon(IconName::RefreshCw)
                            .accessibility_label("Refresh search")
                            .tooltip("Refresh search")
                            .on_click(cx.listener(|view, _, _, cx| view.search(cx))),
                    )
            }))
            .when(count > 0, |d| {
                d.child(
                    uniform_list(
                        "editor-matches",
                        count,
                        cx.processor(|v, range: Range<usize>, _, cx| {
                            let Some(p) = &v.project.picker else {
                                return vec![];
                            };
                            let theme = cx.theme();
                            range
                                .filter_map(|i| {
                                    let hit = p.results.get(i)?;
                                    Some(
                                        div()
                                            .id(("editor-match", i))
                                            .w_full()
                                            .test_support()
                                            .role(Role::Button)
                                            .aria_label(hit.detail.clone())
                                            .cursor_pointer()
                                            .h(px(43.))
                                            .px_3()
                                            .flex()
                                            .flex_col()
                                            .justify_center()
                                            .when(i == p.selected, |d| d.bg(theme.list_active))
                                            .hover(|d| d.bg(theme.list_hover))
                                            .child(div().text_sm().truncate().child(
                                                StyledText::new(hit.label.clone()).with_highlights(
                                                    hit.highlight.clone().map(|range| {
                                                        (
                                                            range,
                                                            HighlightStyle {
                                                                background_color: Some(
                                                                    theme.list_active,
                                                                ),
                                                                font_weight: Some(FontWeight::BOLD),
                                                                ..Default::default()
                                                            },
                                                        )
                                                    }),
                                                ),
                                            ))
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(theme.muted_foreground)
                                                    .truncate()
                                                    .child(hit.detail.clone()),
                                            )
                                            .on_click(cx.listener(move |v, _, w, cx| {
                                                v.finish_picker(Some(i), w, cx)
                                            })),
                                    )
                                })
                                .collect()
                        }),
                    )
                    .track_scroll(&picker.scroll)
                    .h(px(43. * count.min(8) as f32))
                    .min_h_0(),
                )
            })
            .when(!picker.feedback.is_empty(), |d| {
                d.child(
                    div()
                        .id("editor-search-status")
                        .test_support()
                        .role(Role::Status)
                        .aria_label(picker.feedback.clone())
                        .px_3()
                        .py_1()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(picker.feedback.clone()),
                )
            });
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .bg(black().opacity(0.20))
                .flex()
                .justify_center()
                .items_start()
                .p_4()
                .child(body)
                .into_any_element(),
        )
    }

    pub(super) fn picker_focus(&self, cx: &App) -> Option<FocusHandle> {
        self.project
            .picker
            .as_ref()
            .map(|p| p.input.focus_handle(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::{AtomicBool, HashMap, Options, Rope, TextQuery, quick_open, search_text};
    use std::{fs, sync::atomic::Ordering};

    #[test]
    fn quick_open_keeps_recent_files_first_and_ranks_queries() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let main = root.join("main.rs");
        let later = root.join("some_main.rs");
        fs::write(&main, "").unwrap();
        fs::write(&later, "").unwrap();
        let cancelled = AtomicBool::new(false);
        let (files, _) = quick_open(root, "", vec![(later, false)], &[], &cancelled);
        assert_eq!(files[0].label, "some_main.rs");
        let (files, _) = quick_open(root, "main", vec![], &[], &cancelled);
        assert_eq!(files[0].location.path, main);
        cancelled.store(true, Ordering::Relaxed);
        assert!(
            quick_open(root, "main", vec![], &[], &cancelled)
                .0
                .is_empty()
        );
    }

    #[test]
    fn searches_the_draft_and_marks_each_unicode_match() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let active = root.join("main.rs");
        fs::write(&active, "needle on disk\n").unwrap();
        fs::write(root.join("other.txt"), "needle").unwrap();
        let flag = AtomicBool::new(false);
        let query = TextQuery::new(
            "needle",
            "*.rs",
            Options {
                case_sensitive: false,
                whole_word: true,
            },
        )
        .unwrap();
        let draft = Rope::from("first\n界😀 NEEDLE needle needlework");
        let (hits, _) = search_text(root, &query, HashMap::from([(active, draft)]), &[], &flag);
        assert_eq!(hits.len(), 2);
        for (hit, (column, expected)) in hits.iter().zip([(4, "NEEDLE"), (11, "needle")]) {
            assert!(hit.live);
            assert_eq!(hit.location.position, Some((2, column)));
            assert_eq!(&hit.label[hit.highlight.clone().unwrap()], expected);
        }
    }

    #[test]
    fn relative_globs_respect_directory_separators() {
        let options = Options::default();
        for (glob, paths) in [
            ("*.rs", [true, true, true]),
            ("src/*.rs", [false, true, false]),
            ("src/**/*.rs", [false, true, true]),
        ] {
            let query = TextQuery::new("needle", glob, options).unwrap();
            for (file, matches) in ["root.rs", "src/top.rs", "src/deep/inner.rs"]
                .into_iter()
                .zip(paths)
            {
                assert_eq!(
                    query.includes(std::path::Path::new(file)),
                    matches,
                    "{glob} against {file}"
                );
            }
        }
    }

    #[test]
    fn whole_words_include_combining_marks_and_live_results_require_the_same_position() {
        let query = TextQuery::new(
            "cafe",
            "",
            Options {
                whole_word: true,
                ..Options::default()
            },
        )
        .unwrap();
        let original = Rope::from("cafe\u{301}\ncafe\n");
        assert!(!query.matches_at(&original, 0, 0));
        assert!(query.matches_at(&original, 1, 0));
        let shifted = Rope::from("\ncafe\u{301}\ncafe\n");
        assert!(!query.matches_at(&shifted, 1, 0));
        assert!(query.matches_at(&shifted, 2, 0));
    }

    #[test]
    fn disk_search_respects_ignores_case_bom_and_the_scan_limit() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        fs::write(root.join(".ignore"), "ignored.rs\n").unwrap();
        fs::write(root.join("ignored.rs"), "needle").unwrap();
        fs::write(root.join("main.rs"), "\u{feff}needle NEEDLE").unwrap();
        let large = fs::File::create(root.join("large.rs")).unwrap();
        large.set_len(super::MAX_DISK_BYTES + 1).unwrap();
        let query = TextQuery::new(
            "needle",
            "*.rs",
            Options {
                case_sensitive: true,
                whole_word: false,
            },
        )
        .unwrap();
        let (hits, status) =
            search_text(root, &query, HashMap::new(), &[], &AtomicBool::new(false));
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].location.position, Some((1, 1)));
        assert!(status.contains("1 skipped (over 4 MiB)"));
    }
}
