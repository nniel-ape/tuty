//! Native Git extension. Views own browsing state and commit drafts.
mod changes;
pub mod repository;
mod sections;
mod view;
mod worker;
mod writes;
pub use writes::drain_writes;

use anyhow::Result;
use gpui_kit::{
    assets::IconName,
    component::{
        diff::{DiffFile, DiffMode, DiffSide, DiffState},
        input::{InputEvent, InputState},
    },
    *,
};
use repository::{Area, Change, Details, History, Repository};
use std::{env, os::unix::fs::PermissionsExt, path::PathBuf, sync::Arc};
use tuty_extension::{Command, Event, Extension, FileLocation, Intent};
use worker::Worker;

// Both the viewer and the terminal tool must discover Git state from the
// workspace, even if the GUI or session server was started in a Git hook.
const REPOSITORY_ENV: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_PREFIX",
];

// Finder's PATH may omit Homebrew. Keep lookup off the UI thread and never
// resolve an executable against a repository-relative PATH entry.
fn lazygit() -> Option<String> {
    env::split_paths(&env::var_os("PATH").unwrap_or_default())
        .filter(|p| p.is_absolute())
        .chain(["/opt/homebrew/bin".into(), "/usr/local/bin".into()])
        .map(|dir| dir.join("lazygit"))
        .find(|path| {
            path.metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
        .and_then(|path| path.into_os_string().into_string().ok())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Request {
    Refresh,
    Details,
    Patch,
}

struct RequestedFile {
    path: PathBuf,
    window: AnyWindowHandle,
}

struct Log {
    history: History,
    limit: usize,
    selected: usize,
    details: Option<Details>,
}

#[derive(Default)]
struct Browse {
    repo: Option<Arc<Repository>>,
    log: Option<Log>,
    rows: Vec<Row>,
    selected: Option<usize>,
    files: UniformListScrollHandle,
    diff: Option<Entity<DiffState>>,
    sections: sections::Sections,
    sidebar: Option<bool>,
}

enum Row {
    Heading(Area, usize),
    Change(usize),
}

fn rows(changes: &[Change]) -> Vec<Row> {
    let mut rows = Vec::with_capacity(changes.len() + 3);
    let mut offset = 0;
    for group in changes.chunk_by(|a, b| a.area == b.area) {
        rows.push(Row::Heading(group[0].area.clone(), group.len()));
        rows.extend((offset..offset + group.len()).map(Row::Change));
        offset += group.len();
    }
    rows
}

fn same_patch(old: &[DiffFile], files: &[DiffFile]) -> bool {
    old.len() == files.len()
        && old.iter().zip(files).all(|(a, b)| {
            a.status() == b.status()
                && a.path() == b.path()
                && a.extended_headers() == b.extended_headers()
                && a.conflicts().len() == b.conflicts().len()
                && a.conflicts().iter().zip(b.conflicts()).all(|(a, b)| {
                    a.lines() == b.lines()
                        && a.current_lines() == b.current_lines()
                        && a.base_lines() == b.base_lines()
                        && a.incoming_lines() == b.incoming_lines()
                        && a.current_label() == b.current_label()
                        && a.base_label() == b.base_label()
                        && a.incoming_label() == b.incoming_label()
                })
                && a.source_lines().eq(b.source_lines())
        })
}

/// One native view per workspace. Reparenting this entity keeps the current
/// selection, diff mode and scroll positions.
/// Reads Git status on a cancellable worker without creating the Git working view.
pub struct BarReader(Worker);

impl BarReader {
    pub fn start() -> anyhow::Result<Self> {
        Worker::start().map(Self)
    }

    pub async fn read(&self, root: PathBuf) -> anyhow::Result<tuty_extension::BarStatus> {
        self.0
            .run(async move { repository::bar_status(&root).await })
            .await
    }
}

fn bar_status_reader() -> Option<tuty_extension::BarStatusReader> {
    let reader = std::rc::Rc::new(BarReader::start().ok()?);
    Some(Box::new(move |root, cx| {
        let Some(root) = root else {
            return Task::ready(tuty_extension::BarStatus::default());
        };
        let reader = reader.clone();
        cx.spawn(async move |_| reader.read(root).await.unwrap_or_default())
    }))
}

fn bar_popover(status: &tuty_extension::BarStatus, open: tuty_extension::BarAction) -> AnyElement {
    use gpui_kit::component::{Sizable, button::Button};
    div()
        .id("git-bar-status")
        .test_support()
        .role(Role::Group)
        .aria_label("Git status")
        .w(px(236.))
        .flex()
        .flex_col()
        .gap_2()
        .child(div().text_sm().child(if status.detail.is_empty() {
            "Git status unavailable".to_owned()
        } else {
            status.detail.clone()
        }))
        .child(
            Button::new("open-git-from-bar")
                .outline()
                .small()
                .label("Open Git")
                .on_click(move |_, window, cx| open(window, cx)),
        )
        .into_any_element()
}

pub struct Git {
    project: PathBuf,
    focus: FocusHandle,
    worker: Option<Worker>,
    pending: Option<(Request, Task<()>)>,
    navigation: Option<Task<()>>,
    repo: Option<Arc<Repository>>,
    draft: Option<writes::CommitDraft>,
    draft_open: bool,
    change_list: changes::ChangeList,
    write_feedback: Option<(bool, String)>,
    feedback_expiry: Option<Task<()>>,
    last_refresh: Option<std::time::Instant>,
    seen_write: u64,
    shown: bool,
    lazygit: Option<String>,
    log: Option<Log>,
    history_filter: Entity<InputState>,
    history_search: Option<Task<()>>,
    history_copy: Option<Task<()>>,
    other_browse: Browse,
    commits: UniformListScrollHandle,
    rows: Vec<Row>,
    selected: Option<usize>,
    requested_file: Option<RequestedFile>,
    draft_paths: Vec<PathBuf>,
    refresh_requested: bool,
    files: UniformListScrollHandle,
    diff: Option<Entity<DiffState>>,
    sections: sections::Sections,
    stage: Option<repository::Stage>,
    mode: DiffMode,
    full: bool,
    wrap: bool,
    width: f32,
    sidebar: Option<bool>,
    error: Option<String>,
}

impl Focusable for Git {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
impl EventEmitter<Event> for Git {}

impl Extension for Git {
    const KEY: &'static str = "git";
    const TITLE: &'static str = "Git";
    const ICON: IconName = IconName::GitBranch;
    const BAR_ITEMS: &'static [tuty_extension::BarItem] = &[tuty_extension::BarItem {
        id: "git",
        label: "Git",
        icon: IconName::GitBranch,
        default_display: tuty_extension::BarDisplay::Status,
        popover: Some(bar_popover),
        command: None,
        indicator: false,
        custom: None,
        read_status: Some(bar_status_reader),
    }];
    const COMMANDS: &'static [Command] = &[
        Command {
            id: "git-stage",
            title: "Stage selected file",
            shortcut: "cmd-alt-shift-s",
        },
        Command {
            id: "git-unstage",
            title: "Unstage selected file",
            shortcut: "cmd-alt-shift-u",
        },
        Command {
            id: "git-commit",
            title: "Commit staged changes",
            shortcut: "cmd-alt-shift-c",
        },
        Command {
            id: "git-fetch",
            title: "Fetch from remote",
            shortcut: "cmd-alt-shift-f",
        },
        Command {
            id: "git-pull",
            title: "Pull from upstream",
            shortcut: "cmd-alt-shift-p",
        },
        Command {
            id: "git-push",
            title: "Push to upstream",
            shortcut: "cmd-alt-shift-h",
        },
        Command {
            id: "history",
            title: "Toggle commit history",
            shortcut: "cmd-alt-y",
        },
        Command {
            id: "lazygit",
            title: "Open Lazygit in a new tab",
            shortcut: "cmd-alt-l",
        },
        Command {
            id: "refresh",
            title: "Refresh repository",
            shortcut: "cmd-r",
        },
        Command {
            id: "files",
            title: "Toggle changed files",
            shortcut: "cmd-b",
        },
        Command {
            id: "mode",
            title: "Toggle split diff",
            shortcut: "cmd-shift-d",
        },
        Command {
            id: "next",
            title: "Next change",
            shortcut: "f7",
        },
        Command {
            id: "previous",
            title: "Previous change",
            shortcut: "shift-f7",
        },
        Command {
            id: "open",
            title: "Open working file in Editor",
            shortcut: "cmd-enter",
        },
    ];

    fn new(project: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        cx.on_focus_out(&focus, window, |view, _, _, cx| {
            if view.navigation.take().is_some() {
                cx.notify();
            }
        })
        .detach();
        let history_filter =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search commit history"));
        cx.subscribe(&history_filter, |view, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                view.queue_history_search(cx);
            }
        })
        .detach();
        let mut view = Self {
            project,
            focus,
            worker: None,
            pending: None,
            navigation: None,
            repo: None,
            draft: None,
            draft_open: false,
            change_list: changes::ChangeList::new(window, cx),
            write_feedback: None,
            feedback_expiry: None,
            last_refresh: None,
            seen_write: 0,
            shown: true,
            lazygit: None,
            log: None,
            history_filter,
            history_search: None,
            history_copy: None,
            other_browse: Browse::default(),
            commits: UniformListScrollHandle::new(),
            rows: vec![],
            selected: None,
            requested_file: None,
            draft_paths: vec![],
            refresh_requested: false,
            files: UniformListScrollHandle::new(),
            diff: None,
            sections: sections::Sections::default(),
            stage: None,
            mode: DiffMode::Unified,
            full: false,
            wrap: false,
            width: 900.,
            sidebar: None,
            error: None,
        };
        writes::observe(cx);
        view.refresh(cx);
        view
    }

    fn visible(&mut self, shown: bool, cx: &mut Context<Self>) {
        self.shown = shown;
        if shown {
            self.refresh(cx);
        } else {
            // A late line lookup must not move focus after the user leaves.
            self.pending = None;
            self.navigation = None;
            self.change_list.preparing = None;
            self.history_search = None;
            self.history_copy = None;
        }
    }

    fn available(&self, command: &str, cx: &App) -> bool {
        match command {
            "refresh" | "files" | "history" => true,
            "lazygit" => self.repo.is_some(),
            "git-stage" | "git-unstage" | "git-commit" | "git-fetch" | "git-pull" | "git-push" => {
                self.write_available(command, cx)
            }
            "next" | "previous" | "mode" => self.diff.is_some(),
            "open" => {
                !self.loading(Request::Refresh)
                    && self.current().is_some_and(|change| {
                        if matches!(change.area, Area::Commit(_)) {
                            self.selected
                                .and_then(|index| self.sections.entries.get(index))
                                .and_then(|section| section.preview.as_ref())
                                .is_some_and(|preview| preview.working_file)
                        } else {
                            change.kind != 'D'
                        }
                    })
            }
            _ => false,
        }
    }

    fn handle(&mut self, intent: Intent, window: &mut Window, cx: &mut Context<Self>) {
        if let Intent::DraftPaths(paths) = intent {
            if self.draft_paths != paths {
                self.draft_paths = paths;
                cx.notify();
            }
            return;
        }
        if let Intent::FileSaved(path) = intent {
            if self.shown
                && path.starts_with(self.repo.as_ref().map_or(&self.project, |repo| &repo.root))
            {
                if self.pending.is_none() && self.navigation.is_none() && !self.writing(cx) {
                    self.refresh(cx);
                } else {
                    self.refresh_requested = true;
                }
            }
            return;
        }
        if let Intent::ShowChanges(path) = intent {
            self.reset_change_selection(None);
            self.requested_file = Some(RequestedFile {
                path,
                window: window.window_handle(),
            });
            if self.log.is_some() {
                self.switch_browse(cx);
            } else {
                self.refresh(cx);
            }
            return;
        }
        let Intent::Command(id) = intent else { return };
        if !self.available(id, cx) {
            return;
        }
        match id {
            "git-stage" | "git-unstage" | "git-commit" | "git-fetch" | "git-pull" | "git-push" => {
                self.write_command(id, window, cx);
            }
            "history" => {
                self.focus.focus(window, cx);
                self.switch_browse(cx);
            }
            "lazygit" => {
                if let Some(program) = &self.lazygit {
                    self.focus.focus(window, cx);
                    // The server owns the child's environment. Clear these
                    // variables at exec time without invoking a shell.
                    let mut args: Vec<_> = REPOSITORY_ENV
                        .iter()
                        .flat_map(|&name| ["-u".to_owned(), name.to_owned()])
                        .collect();
                    args.push(program.clone());
                    cx.emit(Event::OpenTerminal {
                        name: "Lazygit",
                        program: "/usr/bin/env".into(),
                        args,
                    });
                } else {
                    self.error = Some(
                        "Lazygit not found. Install lazygit and refresh, or run Git in a terminal."
                            .into(),
                    );
                }
            }
            "refresh" => self.refresh(cx),
            "files" => self.sidebar = Some(!self.show_files()),
            "open" => self.open(None, cx),
            "mode" => {
                self.mode = if self.mode == DiffMode::Unified {
                    DiffMode::Split
                } else {
                    DiffMode::Unified
                };
                if let Some(state) = &self.diff {
                    state.update(cx, |state, cx| state.set_mode(self.mode, cx));
                }
            }
            "next" | "previous" => {
                self.sections.follow_scroll = true;
                if let Some(state) = &self.diff {
                    state.update(cx, |state, cx| {
                        if id == "next" {
                            state.next_change(cx)
                        } else {
                            state.previous_change(cx)
                        }
                    });
                }
            }
            _ => {}
        }
        cx.notify();
    }
}

impl Git {
    fn current_has_draft(&self) -> bool {
        let (Some(repo), Some(change)) = (&self.repo, self.current()) else {
            return false;
        };
        std::iter::once(&change.path)
            .chain(change.original.as_ref())
            .any(|path| self.draft_paths.contains(&repo.root.join(path)))
    }

    fn switch_browse(&mut self, cx: &mut Context<Self>) {
        self.navigation = None;
        self.history_search = None;
        self.history_copy = None;
        let show_history = self.log.is_none();
        let previous = std::mem::take(&mut self.other_browse);
        self.other_browse = Browse {
            repo: std::mem::replace(&mut self.repo, previous.repo),
            log: std::mem::replace(&mut self.log, previous.log),
            rows: std::mem::replace(&mut self.rows, previous.rows),
            selected: std::mem::replace(&mut self.selected, previous.selected),
            files: std::mem::replace(&mut self.files, previous.files),
            diff: std::mem::replace(&mut self.diff, previous.diff),
            sections: std::mem::replace(&mut self.sections, previous.sections),
            sidebar: std::mem::replace(&mut self.sidebar, previous.sidebar),
        };
        if show_history && self.log.is_none() {
            self.sidebar = Some(true);
            self.log = Some(Log {
                limit: 200,
                history: History {
                    commits: vec![],
                    more: false,
                },
                selected: 0,
                details: None,
            });
        }
        self.stage = None;
        if let Some(diff) = &self.diff {
            diff.update(cx, |state, cx| state.set_mode(self.mode, cx));
        }
        self.refresh(cx);
    }

    fn show_files(&self) -> bool {
        self.sidebar
            .unwrap_or(self.width >= 590. || self.selected.is_none())
    }

    fn changes(&self) -> &[Change] {
        if let Some(log) = &self.log {
            return log.details.as_ref().map_or(&[], |d| &d.changes);
        }
        self.repo.as_ref().map_or(&[], |repo| &repo.changes)
    }

    fn current(&self) -> Option<&Change> {
        self.changes().get(self.selected?)
    }

    fn loading(&self, kind: Request) -> bool {
        self.pending.as_ref().is_some_and(|(k, _)| *k == kind)
    }

    fn request<T: Send + 'static>(
        &mut self,
        kind: Request,
        work: impl Future<Output = Result<T>> + Send + 'static,
        publish: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        self.error = None;
        self.pending = None;
        cx.notify();
        if self.worker.is_none() {
            match Worker::start() {
                Ok(worker) => self.worker = Some(worker),
                Err(error) => {
                    self.error = Some(format!("Start Git worker · {error:#}"));
                    return;
                }
            }
        }
        let Some(worker) = self.worker.clone() else {
            return;
        };
        self.pending = Some((
            kind,
            cx.spawn(async move |view, cx| {
                let result = worker.run(work).await;
                let _ = view.update(cx, |view, cx| {
                    view.pending = None;
                    match result {
                        Ok(value) => publish(view, value, cx),
                        Err(error) => {
                            if kind == Request::Patch {
                                view.diff = None;
                            }
                            if kind == Request::Refresh {
                                view.repo = None;
                                view.requested_file = None;
                                view.log = None;
                                view.rows.clear();
                                view.selected = None;
                                view.diff = None;
                            }
                            view.error = Some(format!("{error:#}"));
                        }
                    }
                    cx.notify();
                });
            }),
        ));
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.refresh_requested = false;
        self.refresh_list(self.log.as_ref().map(|log| log.limit), cx);
    }

    fn copy_commit_message(&mut self, id: String, cx: &mut Context<Self>) {
        self.history_copy = None;
        if let Some(log) = &self.log
            && log
                .history
                .commits
                .get(log.selected)
                .is_some_and(|commit| commit.id == id)
            && let Some(details) = &log.details
        {
            cx.write_to_clipboard(ClipboardItem::new_string(details.message.clone()));
            return;
        }
        let (Some(repo), Some(worker)) = (self.repo.clone(), self.worker.clone()) else {
            return;
        };
        self.history_copy = Some(cx.spawn(async move |view, cx| {
            let result = worker
                .run(async move { repo.commit_message(&id).await })
                .await;
            let _ = view.update(cx, |view, cx| {
                view.history_copy = None;
                match result {
                    Ok(message) => cx.write_to_clipboard(ClipboardItem::new_string(message)),
                    Err(error) => {
                        view.error = Some(format!("Read commit message · {error:#}"));
                        cx.notify();
                    }
                }
            });
        }));
    }

    fn queue_history_search(&mut self, cx: &mut Context<Self>) {
        self.history_search = Some(cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(120))
                .await;
            let _ = view.update(cx, |view, cx| {
                view.history_search = None;
                if view.log.is_some() && view.shown {
                    view.refresh_list(Some(200), cx);
                }
            });
        }));
    }

    fn refresh_list(&mut self, limit: Option<usize>, cx: &mut Context<Self>) {
        let project = self.project.clone();
        let write_revision = writes::revision(cx);
        let query = self.history_filter.read(cx).value().to_string();
        self.request(
            Request::Refresh,
            async move {
                let repo = Repository::open(&project).await?;
                let history = match limit {
                    Some(limit) => Some(repo.search_history(&query, limit).await?),
                    None => None,
                };
                Ok((Arc::new(repo), history, lazygit()))
            },
            move |view, (repo, history, lazygit), cx| {
                if writes::publish(view, &repo, cx)
                    .is_some_and(|revision| revision > write_revision)
                {
                    view.refresh_list(limit, cx);
                    return;
                }
                view.lazygit = lazygit;
                view.last_refresh = Some(std::time::Instant::now());
                if let Some(history) = history {
                    let count_limit = limit.unwrap_or(200);
                    let active = view
                        .log
                        .as_ref()
                        .and_then(|log| log.history.commits.get(log.selected));
                    let index = active.and_then(|commit| {
                        history.commits.iter().position(|row| row.id == commit.id)
                    });
                    view.repo = Some(repo);
                    if let (Some(index), Some(log)) = (index, &mut view.log)
                        && log.details.is_some()
                    {
                        if log.selected != index {
                            view.commits.scroll_to_item(index, ScrollStrategy::Nearest);
                        }
                        log.selected = index;
                        log.limit = count_limit;
                        log.history = history;
                        view.load_patch(cx);
                    } else {
                        view.log = Some(Log {
                            limit: count_limit,
                            history,
                            selected: 0,
                            details: None,
                        });
                        view.select_commit(index.unwrap_or(0), cx);
                    }
                    return;
                }
                let requested = view.requested_file.take();
                let target = requested.as_ref().and_then(|request| {
                    repo.changes
                        .iter()
                        .enumerate()
                        .filter(|(_, change)| repo.root.join(&change.path) == request.path)
                        .min_by_key(|(_, change)| {
                            (
                                !view.change_matches_filter(change, cx),
                                match change.area {
                                    Area::Worktree => 0,
                                    Area::Index => 1,
                                    _ => 2,
                                },
                            )
                        })
                        .map(|(index, _)| index)
                });
                if let (Some(index), Some(request)) = (target, &requested) {
                    view.reveal_requested_change(&repo.changes[index], request.window, cx);
                }
                let next = view.next_change_index(&repo);
                let selected = target
                    .or(next)
                    .or_else(|| {
                        view.current().and_then(|current| {
                            repo.changes
                                .iter()
                                .position(|c| c.area == current.area && c.path == current.path)
                                .or_else(|| {
                                    repo.changes.iter().position(|c| c.path == current.path)
                                })
                        })
                    })
                    .unwrap_or_else(|| {
                        view.selected
                            .unwrap_or(0)
                            .min(repo.changes.len().saturating_sub(1))
                    });
                let next_changed = next.is_some_and(|index| {
                    view.current()
                        .zip(repo.changes.get(index))
                        .is_none_or(|(a, b)| a.path != b.path || a.area != b.area)
                });
                view.log = None;
                view.repo = Some(repo);
                view.rebuild_change_rows(cx);
                view.refresh_change_counts(cx);
                view.set_file_selection(selected);
                view.sections.jump_on_refresh |= target.is_some() || next_changed;
                view.load_patch(cx);
                if target.is_none()
                    && let Some(request) = requested
                {
                    view.set_write_feedback(
                        Some((false, format!("No changes for {}", request.path.display()))),
                        cx,
                    );
                }
            },
            cx,
        );
    }

    fn select_commit(&mut self, index: usize, cx: &mut Context<Self>) {
        self.navigation = None;
        let (Some(repo), Some(log)) = (self.repo.clone(), &mut self.log) else {
            return;
        };
        if log.selected == index && log.details.is_some() {
            return;
        }
        log.details = None;
        self.rows.clear();
        self.selected = None;
        self.diff = None;
        let Some(commit) = log.history.commits.get(index).cloned() else {
            return;
        };
        log.selected = index;
        self.commits.scroll_to_item(index, ScrollStrategy::Nearest);
        self.request(
            Request::Details,
            async move {
                let details = repo.details(&commit).await?;
                let rows = rows(&details.changes);
                Ok((details, rows))
            },
            |view, (details, rows), cx| {
                if let Some(log) = &mut view.log {
                    log.details = Some(details);
                    view.rows = rows;
                    view.select(0, cx);
                }
            },
            cx,
        );
    }

    fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        self.navigation = None;
        if self.selected != Some(index) {
            self.remember_diff_position(cx);
        }
        self.set_file_selection(index);
        if self.loading(Request::Refresh) {
            self.sections.jump_on_refresh = true;
            cx.notify();
            return;
        }
        self.sync_sections(true, cx);
        self.update_section_actions();
        self.load_sections(false, cx);
        cx.notify();
    }

    fn load_patch(&mut self, cx: &mut Context<Self>) {
        if self.loading(Request::Refresh) || self.loading(Request::Details) {
            cx.notify();
            return;
        }
        let jump = std::mem::take(&mut self.sections.jump_on_refresh);
        self.sync_sections(jump, cx);
        self.stage = None;
        for section in &mut self.sections.entries {
            section.fresh = false;
        }
        self.load_sections(true, cx);
    }

    fn open(&mut self, at: Option<(DiffSide, usize)>, cx: &mut Context<Self>) {
        if let Some(index) = self.selected {
            self.open_file(index, at, cx);
        }
    }

    fn open_file(&mut self, index: usize, at: Option<(DiffSide, usize)>, cx: &mut Context<Self>) {
        let (Some(repo), Some(change)) = (self.repo.clone(), self.changes().get(index).cloned())
        else {
            return;
        };
        if matches!(change.area, Area::Commit(_)) {
            if at.is_none() {
                let path = repo.root.join(&change.path);
                self.lookup_location(
                    async move {
                        anyhow::ensure!(
                            path.is_file(),
                            "There is no working file at {}",
                            path.display()
                        );
                        Ok(path.into())
                    },
                    cx,
                );
            }
            return;
        }
        if change.kind == 'D' {
            return;
        }
        if let Some((side, line)) = at {
            self.lookup_location(async move { repo.location(&change, side, line).await }, cx);
        } else {
            self.navigation = None;
            cx.emit(Event::Open(repo.root.join(&change.path).into()));
        }
    }

    fn lookup_location(
        &mut self,
        work: impl Future<Output = Result<FileLocation>> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let Some(worker) = self.worker.clone() else {
            return;
        };
        self.navigation = Some(cx.spawn(async move |view, cx| {
            let result = worker.run(work).await;
            let _ = view.update(cx, |view, cx| {
                view.navigation = None;
                match result {
                    Ok(location) => cx.emit(Event::Open(location)),
                    Err(error) => view.error = Some(format!("{error:#}")),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }
}
