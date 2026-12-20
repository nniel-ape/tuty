//! Native Git extension. Views own browsing state and commit drafts.
pub mod repository;
mod view;
mod worker;
mod writes;
pub use writes::drain_writes;

use anyhow::Result;
use gpui_kit::{
    assets::IconName,
    component::{
        diff::{DiffFile, DiffMode, DiffSide, DiffState},
        input::InputState,
    },
    *,
};
use repository::{Area, Change, Details, History, Repository};
use std::{env, os::unix::fs::PermissionsExt, path::PathBuf, sync::Arc};
use tuty_extension::{Command, Event, Extension, Intent};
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
    Location,
}

struct Log {
    history: History,
    selected: usize,
    details: Option<Details>,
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
pub struct Git {
    project: PathBuf,
    focus: FocusHandle,
    worker: Option<Worker>,
    pending: Option<(Request, Task<()>)>,
    repo: Option<Arc<Repository>>,
    draft: Option<Entity<InputState>>,
    write_feedback: Option<(bool, String)>,
    seen_write: u64,
    shown: bool,
    lazygit: Option<String>,
    log: Option<Log>,
    commits: UniformListScrollHandle,
    rows: Vec<Row>,
    selected: Option<usize>,
    files: UniformListScrollHandle,
    diff: Option<Entity<DiffState>>,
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
            if view.loading(Request::Location) {
                view.pending = None;
                cx.notify();
            }
        })
        .detach();
        let mut view = Self {
            project,
            focus,
            worker: None,
            pending: None,
            repo: None,
            draft: None,
            write_feedback: None,
            seen_write: 0,
            shown: true,
            lazygit: None,
            log: None,
            commits: UniformListScrollHandle::new(),
            rows: vec![],
            selected: None,
            files: UniformListScrollHandle::new(),
            diff: None,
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
        }
    }

    fn available(&self, command: &str, cx: &App) -> bool {
        match command {
            "refresh" | "files" | "history" => true,
            "lazygit" => self.repo.is_some(),
            "git-stage" | "git-unstage" | "git-commit" | "git-pull" | "git-push" => {
                self.write_available(command, cx)
            }
            "next" | "previous" | "mode" => self.diff.is_some(),
            "open" => {
                !self.loading(Request::Refresh)
                    && self
                        .current()
                        .is_some_and(|c| !matches!(c.area, Area::Commit(_)) && c.kind != 'D')
            }
            _ => false,
        }
    }

    fn handle(&mut self, intent: Intent, window: &mut Window, cx: &mut Context<Self>) {
        let Intent::Command(id) = intent else { return };
        if !self.available(id, cx) {
            return;
        }
        match id {
            "git-stage" | "git-unstage" | "git-commit" | "git-pull" | "git-push" => {
                self.write_command(id, window, cx);
            }
            "history" => {
                self.focus.focus(window, cx);
                self.sidebar = self.log.is_none().then_some(true);
                self.refresh_list(self.log.is_none().then_some(200), cx);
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
        self.refresh_list(
            self.log.as_ref().map(|l| l.history.commits.len().max(200)),
            cx,
        );
    }

    fn refresh_list(&mut self, limit: Option<usize>, cx: &mut Context<Self>) {
        let project = self.project.clone();
        let write_revision = writes::revision(cx);
        self.request(
            Request::Refresh,
            async move {
                let repo = Repository::open(&project).await?;
                let (history, files) = match limit {
                    Some(limit) => (Some(repo.history(limit).await?), Vec::new()),
                    None => (None, rows(&repo.changes)),
                };
                Ok((Arc::new(repo), history, files, lazygit()))
            },
            move |view, (repo, history, files, lazygit), cx| {
                if writes::publish(view, &repo, cx)
                    .is_some_and(|revision| revision > write_revision)
                {
                    view.refresh_list(limit, cx);
                    return;
                }
                view.lazygit = lazygit;
                if let Some(history) = history {
                    let active = view
                        .log
                        .as_ref()
                        .and_then(|l| l.history.commits.get(l.selected));
                    let index =
                        active.and_then(|c| history.commits.iter().position(|v| v.id == c.id));
                    view.repo = Some(repo);
                    if let (Some(index), Some(log)) = (index, &mut view.log)
                        && log.details.is_some()
                    {
                        log.selected = index;
                        log.history = history;
                        view.load_patch(cx);
                    } else {
                        view.log = Some(Log {
                            history,
                            selected: 0,
                            details: None,
                        });
                        view.select_commit(index.unwrap_or(0), cx);
                    }
                    return;
                }
                let selected = view
                    .current()
                    .and_then(|current| {
                        repo.changes
                            .iter()
                            .position(|c| c.area == current.area && c.path == current.path)
                            .or_else(|| repo.changes.iter().position(|c| c.path == current.path))
                    })
                    .unwrap_or_else(|| {
                        view.selected
                            .unwrap_or(0)
                            .min(repo.changes.len().saturating_sub(1))
                    });
                if view
                    .current()
                    .zip(repo.changes.get(selected))
                    .is_some_and(|(a, b)| a.path == b.path && a.area == b.area)
                {
                    view.selected = Some(selected);
                } else {
                    view.diff = None;
                }
                view.log = None;
                view.rows = files;
                view.repo = Some(repo);
                view.select(selected, cx);
            },
            cx,
        );
    }

    fn select_commit(&mut self, index: usize, cx: &mut Context<Self>) {
        let (Some(repo), Some(log)) = (self.repo.clone(), &mut self.log) else {
            return;
        };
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
        if self.selected != Some(index) {
            self.diff = None;
        }
        self.selected = self.changes().get(index).map(|_| index);
        if let Some(row) = self
            .rows
            .iter()
            .position(|r| matches!(r, Row::Change(i) if *i == index))
        {
            self.files.scroll_to_item(row, ScrollStrategy::Nearest);
        }
        self.load_patch(cx);
    }

    fn load_patch(&mut self, cx: &mut Context<Self>) {
        self.stage = None;
        // The refresh callback selects the next file with the latest display
        // settings. Do not supersede it with a patch for the previous list.
        if self.loading(Request::Refresh) {
            cx.notify();
            return;
        }
        let (Some(repo), Some(change)) = (self.repo.clone(), self.current().cloned()) else {
            self.diff = None;
            return;
        };
        // Refresh in place. Comparing source positions and text on the worker
        // avoids a jump to the top (or losing a selection) on every reveal.
        let full = self.full;
        let previous = self
            .diff
            .as_ref()
            .filter(|state| state.read(cx).context_lines().is_none() == full)
            .map(|state| state.read(cx).files().to_vec());
        self.request(
            Request::Patch,
            async move {
                let stage = if change.area == Area::Worktree {
                    repo.prepare_stage(&change).await.ok()
                } else {
                    None
                };
                let preview = repo.patch(&change, full).await;
                if let Some(stage) = &stage {
                    repo.verify_stage(stage).await?;
                }
                let preview = preview.map(|files| {
                    let same = previous.is_some_and(|old| same_patch(&old, &files));
                    (files, same)
                });
                Ok((preview, stage))
            },
            |view, (preview, stage), cx| {
                view.stage = stage;
                match preview {
                    Err(error) => {
                        view.diff = None;
                        view.error = Some(format!("{error:#}"));
                    }
                    Ok((files, _)) if files.is_empty() => view.diff = None,
                    Ok((files, false)) => {
                        view.diff = Some(cx.new(|cx| {
                            DiffState::new(files, cx)
                                .with_mode(view.mode)
                                .with_context_lines(if view.full { None } else { Some(6) })
                        }));
                    }
                    Ok((_, true)) => {}
                }
            },
            cx,
        );
    }

    fn open(&mut self, at: Option<(DiffSide, usize)>, cx: &mut Context<Self>) {
        let (Some(repo), Some(change)) = (self.repo.clone(), self.current().cloned()) else {
            return;
        };
        if !self.available("open", cx) {
            return;
        }
        if let Some((side, line)) = at {
            self.request(
                Request::Location,
                async move { repo.location(&change, side, line).await },
                |_, location, cx| cx.emit(Event::Open(location)),
                cx,
            );
        } else {
            cx.emit(Event::Open(repo.root.join(&change.path).into()));
        }
    }
}
