//! Project tree and bounded background search. Do not descend into unopened
//! directories until the user actually searches the project.
use super::{Editor, file_icon, name};
use anyhow::{Context as _, Result};
use gpui_kit::{
    assets::IconName,
    component::{
        ActiveTheme, Icon, Sizable,
        button::{Button, ButtonVariants},
        input::{Input, InputEvent, InputState},
    },
    prelude::FluentBuilder,
    *,
};
use std::{
    collections::HashSet,
    fs,
    ops::Range,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{io::AsyncWriteExt, process::Command, time::timeout};
use tuty_extension::FileLocation;

struct Entry {
    path: PathBuf,
    depth: usize,
    directory: bool,
    ignored: bool,
}

struct Tree {
    rows: Vec<Entry>,
    git_batches: Vec<(PathBuf, Vec<usize>)>,
}

impl Tree {
    fn load(root: &Path, expanded: &HashSet<PathBuf>) -> (Vec<Entry>, Result<()>) {
        let mut tree = Self {
            rows: Vec::new(),
            git_batches: vec![(root.to_owned(), Vec::new())],
        };
        let result = tree.list(root, expanded, 0, 0);
        if !tree.rows.is_empty()
            && let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
        {
            runtime.block_on(async {
                let _ = timeout(Duration::from_secs(2), tree.mark_ignored()).await;
            });
        }
        (tree.rows, result)
    }

    fn list(
        &mut self,
        path: &Path,
        expanded: &HashSet<PathBuf>,
        depth: usize,
        mut batch: usize,
    ) -> Result<()> {
        let mut entries = Vec::new();
        for child in fs::read_dir(path).with_context(|| format!("Read {}", path.display()))? {
            let child = child?;
            if child.file_name() == ".git" {
                // A checked-out submodule, linked worktree or nested repository
                // has its own index and ignore rules.
                if path != self.git_batches[batch].0 && !child.file_type()?.is_symlink() {
                    batch = self.git_batches.len();
                    self.git_batches.push((path.to_owned(), Vec::new()));
                }
                continue;
            }
            if child.file_name() == ".DS_Store" {
                continue;
            }
            entries.push(Entry {
                path: child.path(),
                directory: child.file_type()?.is_dir(),
                depth,
                ignored: false,
            });
        }
        entries.sort_by_cached_key(|e| (!e.directory, name(&e.path).to_lowercase()));
        for entry in entries {
            let descend = entry.directory && expanded.contains(&entry.path);
            let path = entry.path.clone();
            self.git_batches[batch].1.push(self.rows.len());
            self.rows.push(entry);
            if descend {
                self.list(&path, expanded, depth + 1, batch)?;
            }
        }
        Ok(())
    }

    async fn mark_ignored(&mut self) {
        for (root, indices) in &self.git_batches {
            if indices.is_empty() {
                continue;
            }
            let mut input = Vec::new();
            for &index in indices {
                let relative = self.rows[index]
                    .path
                    .strip_prefix(root)
                    .expect("tree rows are beneath their Git batch root");
                // Prevent a leading colon from being interpreted as pathspec magic.
                input.extend_from_slice(b"./");
                input.extend_from_slice(relative.as_os_str().as_bytes());
                input.push(0);
            }
            let Some(output) = check_ignore(root, &input).await else {
                continue;
            };
            let ignored: HashSet<_> = output.split(|&byte| byte == 0).collect();
            for (&index, path) in indices.iter().zip(input.split(|&byte| byte == 0)) {
                self.rows[index].ignored = ignored.contains(path);
            }
        }
    }
}

async fn check_ignore(root: &Path, input: &[u8]) -> Option<Vec<u8>> {
    let mut child = Command::new("git")
        .current_dir(root)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_LITERAL_PATHSPECS")
        .env_remove("GIT_GLOB_PATHSPECS")
        .env_remove("GIT_NOGLOB_PATHSPECS")
        .env_remove("GIT_ICASE_PATHSPECS")
        .args(["check-ignore", "-z", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    let mut stdin = child.stdin.take()?;
    let (written, output) = tokio::join!(
        async move { stdin.write_all(input).await },
        child.wait_with_output()
    );
    written.ok()?;
    let output = output.ok()?;
    output.status.success().then_some(output.stdout)
}

#[derive(Default)]
pub(super) struct Project {
    pub show_tree: Option<bool>,
    rows: Vec<Entry>,
    pub(super) expanded: HashSet<PathBuf>,
    tree_task: Option<Task<()>>,
    pub picker: Option<Picker>,
}

pub(super) struct Picker {
    input: Entity<InputState>,
    text: bool,
    results: Vec<Hit>,
    selected: usize,
    scroll: UniformListScrollHandle,
    _changes: Subscription,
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

const LIMIT: usize = 300;
fn search(root: PathBuf, query: String, text: bool, cancelled: &AtomicBool) -> (Vec<Hit>, String) {
    let mut hits = Vec::new();
    let mut skipped = 0;
    let query = if text { query } else { query.to_lowercase() };
    let walker = ignore::WalkBuilder::new(&root)
        .hidden(false)
        .filter_entry(|e| {
            !matches!(
                e.file_name().to_str(),
                Some(".git" | "node_modules" | "target" | ".DS_Store")
            )
        })
        .sort_by_file_path(|a, b| a.cmp(b))
        .build();
    'files: for entry in walker {
        if cancelled.load(Ordering::Relaxed) {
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
        let relative = path.strip_prefix(&root).unwrap_or(&path).to_string_lossy();
        if text {
            if !path.metadata().is_ok_and(|m| m.len() <= 4 * 1024 * 1024) {
                skipped += 1;
                continue;
            }
            let Ok(source) = fs::read_to_string(&path) else {
                skipped += 1;
                continue;
            };
            if source.contains('\0') {
                continue;
            }
            for (index, line) in source.lines().enumerate() {
                if cancelled.load(Ordering::Relaxed) {
                    break 'files;
                }
                for (offset, _) in line.match_indices(&query) {
                    let column = line[..offset].chars().count() + 1;
                    hits.push(Hit {
                        location: FileLocation {
                            path: path.clone(),
                            directory: None,
                            position: Some((index + 1, column)),
                        },
                        label: line
                            .chars()
                            .skip(column.saturating_sub(40))
                            .take(180)
                            .collect::<String>()
                            .trim()
                            .to_owned(),
                        detail: format!("{relative}:{}:{column}", index + 1),
                        score: 0,
                    });
                    if hits.len() == LIMIT {
                        break 'files;
                    }
                }
            }
        } else if let Some(score) = rank(&relative.to_lowercase(), &query) {
            hits.push(Hit {
                label: name(&path),
                detail: relative.into_owned(),
                location: path.into(),
                score,
            });
            if hits.len() >= LIMIT * 2 {
                hits.sort_by_key(|h| h.score);
                hits.truncate(LIMIT);
            }
            if query.is_empty() && hits.len() == LIMIT {
                break;
            }
        }
    }
    hits.sort_by_key(|h| h.score);
    hits.truncate(LIMIT);
    let status = match hits.len() {
        LIMIT => format!("First {LIMIT} results"),
        0 => "No matches".into(),
        count => format!("{count} found"),
    };
    (
        hits,
        if skipped == 0 {
            status
        } else {
            format!("{status} · {skipped} skipped")
        },
    )
}

impl Editor {
    pub(super) fn refresh_tree(&mut self, cx: &mut Context<Self>) {
        let root = self.root.clone();
        let expanded = self.project.expanded.clone();
        let job = cx
            .background_executor()
            .spawn(async move { Tree::load(&root, &expanded) });
        self.project.tree_task = Some(cx.spawn(async move |view, cx| {
            let (rows, result) = job.await;
            let _ = view.update(cx, |view, cx| {
                view.project.rows = rows;
                if let Err(e) = result {
                    view.error = Some(format!("{e:#}"));
                }
                cx.notify();
            });
        }));
    }

    pub(super) fn tree(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        div()
            .id("editor-tree")
            .w(px(208.))
            .max_w(relative(0.35))
            .h_full()
            .flex_shrink_0()
            .bg(theme.sidebar)
            .border_r_1()
            .border_color(theme.border)
            .flex()
            .flex_col()
            .child(
                div()
                    .h(px(32.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .pl_3()
                    .pr_1()
                    .gap_1()
                    .child(
                        div()
                            .truncate()
                            .flex_1()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .child(name(&self.root)),
                    )
                    .child(
                        Button::new("editor-refresh")
                            .ghost()
                            .xsmall()
                            .icon(IconName::RefreshCw)
                            .tooltip("Refresh files")
                            .on_click(cx.listener(|v, _, _, cx| v.refresh_tree(cx))),
                    )
                    .child(
                        Button::new("editor-search")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Search)
                            .tooltip("Search project  ⇧⌘F")
                            .on_click(cx.listener(|v, _, w, cx| v.show_picker(true, w, cx))),
                    ),
            )
            .child(
                uniform_list(
                    "editor-files",
                    self.project.rows.len(),
                    cx.processor(|view, range: Range<usize>, _, cx| {
                        range
                            .filter_map(|index| {
                                let entry = view.project.rows.get(index)?;
                                let path = entry.path.clone();
                                let is_dir = entry.directory;
                                let expanded = view.project.expanded.contains(&path);
                                let active = view.current_path() == Some(path.as_path());
                                let label = name(&path);
                                let icon = if !is_dir {
                                    file_icon(&path)
                                } else if expanded {
                                    IconName::FolderOpen
                                } else {
                                    IconName::Folder
                                };
                                let theme = cx.theme();
                                Some(
                                    div()
                                        .id(("project-file", index))
                                        .w_full()
                                        .test_support()
                                        .role(Role::Button)
                                        .aria_label(label.clone())
                                        .flex()
                                        .items_center()
                                        .gap_1p5()
                                        .h(px(24.))
                                        .pl(px(10. + entry.depth as f32 * 13.))
                                        .pr_1()
                                        .text_sm()
                                        .cursor_pointer()
                                        .when(active, |d| d.bg(theme.sidebar_accent))
                                        .hover(|d| d.bg(theme.list_hover))
                                        .child(Icon::new(icon).small().text_color(if active {
                                            theme.primary
                                        } else {
                                            theme.muted_foreground
                                        }))
                                        .child(
                                            div()
                                                .truncate()
                                                .when(entry.ignored, |d| {
                                                    d.text_color(theme.muted_foreground)
                                                })
                                                .child(label),
                                        )
                                        .on_click(cx.listener(move |view, _, window, cx| {
                                            if is_dir {
                                                if !view.project.expanded.remove(&path) {
                                                    view.project.expanded.insert(path.clone());
                                                }
                                                view.refresh_tree(cx);
                                            } else {
                                                view.open(path.clone().into(), window, cx);
                                            }
                                        })),
                                )
                            })
                            .collect()
                    }),
                )
                .flex_1()
                .min_h_0(),
            )
    }

    pub(super) fn show_picker(&mut self, text: bool, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(if text {
                "Find text in project"
            } else {
                "Find files by name or path"
            })
        });
        let changes = cx.subscribe(&input, |view, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                view.search(cx);
            }
        });
        cx.focus_view(&input, window);
        self.project.picker = Some(Picker {
            input,
            text,
            results: vec![],
            selected: 0,
            scroll: UniformListScrollHandle::new(),
            _changes: changes,
            search: None,
            feedback: String::new(),
        });
        self.search(cx);
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        let Some(p) = &mut self.project.picker else {
            return;
        };
        p.selected = 0;
        p.results.clear();
        p.search = None;
        let query = p.input.read(cx).value().to_string();
        let text = p.text;
        cx.notify();
        if text && query.is_empty() {
            p.feedback.clear();
            return;
        }
        p.feedback = "Searching…".into();
        let root = self.root.clone();
        let cancelled = Arc::new(AtomicBool::new(false));
        let flag = cancelled.clone();
        let task = cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(100))
                .await;
            let (hits, feedback) = cx
                .background_executor()
                .spawn(async move { search(root, query, text, &flag) })
                .await;
            let _ = view.update(cx, |v, cx| {
                if let Some(p) = &mut v.project.picker {
                    p.results = hits;
                    p.feedback = feedback;
                    p.scroll.scroll_to_item(0, ScrollStrategy::Top);
                    cx.notify();
                }
            });
        });
        p.search = Some(Search {
            cancelled,
            _task: task,
        });
    }

    fn finish_picker(&mut self, index: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(picker) = self.project.picker.take() {
            self.focus_handle(cx).focus(window, cx);
            if let Some(hit) = index.and_then(|i| picker.results.get(i)) {
                self.open(hit.location.clone(), window, cx);
            }
            cx.notify();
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
                div()
                    .p_2()
                    .child(Input::new(&picker.input).appearance(false)),
            )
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
                                            .child(
                                                div().text_sm().truncate().child(hit.label.clone()),
                                            )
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
    use super::{AtomicBool, HashSet, Ordering, Path, Tree, fs, search};

    fn git(root: &Path, args: &[&str]) {
        let output = std::process::Command::new("git")
            .current_dir(root)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{:?}", output);
    }

    #[test]
    fn tree_keeps_ignored_rows_and_uses_each_worktree_index() {
        let project = tempfile::tempdir().unwrap();
        let repo = project.path().join("repo");
        let root = repo.join("project");
        let nested = root.join("nested");
        let generated = root.join("generated");
        fs::create_dir_all(&nested).unwrap();
        fs::create_dir(&generated).unwrap();
        git(&repo, &["init", "-q"]);
        git(&nested, &["init", "-q"]);
        fs::write(repo.join(".gitignore"), "*.log\n!keep.log\ngenerated/\n").unwrap();
        fs::write(nested.join(".gitignore"), "*.tmp\n").unwrap();
        for path in [
            "ignored.log",
            "keep.log",
            "tracked.log",
            "generated/child",
            "nested/data.tmp",
            "nested/nested.log",
            ":with\nnewline.log",
        ] {
            fs::write(root.join(path), "").unwrap();
        }
        git(&root, &["add", "-f", "--", "tracked.log"]);
        let (rows, result) = Tree::load(&root, &HashSet::from([nested]));
        result.unwrap();
        let ignored = |path| {
            rows.iter()
                .find(|row| row.path == root.join(path))
                .unwrap()
                .ignored
        };
        assert!(ignored("ignored.log"));
        assert!(ignored("generated"));
        assert!(!rows.iter().any(|row| row.path == generated.join("child")));
        assert!(ignored("nested/data.tmp"));
        assert!(ignored(":with\nnewline.log"));
        assert!(!ignored("nested/nested.log"));
        assert!(!ignored("keep.log"));
        assert!(!ignored("tracked.log"));
        fs::write(repo.join(".gitignore"), "").unwrap();
        let (rows, result) = Tree::load(&root, &HashSet::new());
        result.unwrap();
        assert!(rows.iter().all(|row| !row.ignored));
    }

    #[test]
    fn tree_lists_files_normally_outside_git() {
        let project = tempfile::tempdir().unwrap();
        fs::write(project.path().join("visible.txt"), "").unwrap();
        let (rows, result) = Tree::load(project.path(), &HashSet::new());
        result.unwrap();
        assert_eq!(rows.len(), 1);
        assert!(!rows[0].ignored);
    }

    #[test]
    fn search_respects_ignores_ranks_names_and_locates_unicode_columns() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        fs::create_dir(root.join(".git")).unwrap();
        fs::write(root.join(".gitignore"), "ignored.rs\n").unwrap();
        fs::write(root.join("ignored.rs"), "needle").unwrap();
        fs::write(root.join("main.rs"), "first\n界😀 needle").unwrap();
        fs::write(root.join("some_main.rs"), "").unwrap();
        let flag = AtomicBool::new(false);
        let (files, _) = search(root.into(), "main".into(), false, &flag);
        assert_eq!(files[0].label, "main.rs");
        let (hits, _) = search(root.into(), "needle".into(), true, &flag);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].location.position, Some((2, 4)));
        flag.store(true, Ordering::Relaxed);
        assert!(
            search(root.into(), "main".into(), false, &flag)
                .0
                .is_empty()
        );
    }
}
