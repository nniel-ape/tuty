//! Coordinate accepted writes across views in the application.
use super::{
    Area, Git, Request, Worker,
    repository::{Operation, Repository},
};
use gpui_kit::{
    component::input::{InputState, TextareaState},
    *,
};
use std::{collections::HashMap, path::PathBuf, time::Duration};
use tokio::sync::{oneshot, watch};
use tuty_extension::watch::{Changes, RecursiveMode};

gpui_kit::actions!(git, [SubmitCommit, CancelCommit]);

#[derive(Default)]
struct Writes {
    busy: HashMap<PathBuf, ActiveWrite>,
    finished: HashMap<PathBuf, Completion>,
    completed_repositories: HashMap<PathBuf, u64>,
    revision: u64,
    rejected_drafts: HashMap<PathBuf, CommitText>,
}

#[derive(Clone)]
struct ActiveWrite {
    done: watch::Receiver<()>,
    label: &'static str,
}

#[derive(Clone, Default)]
struct CommitText {
    subject: String,
    description: String,
}

impl CommitText {
    fn message(&self) -> String {
        let subject = self.subject.trim();
        if self.description.trim().is_empty() {
            subject.to_owned()
        } else {
            format!("{subject}\n\n{}", self.description)
        }
    }
}

pub(super) struct CommitDraft {
    pub subject: Entity<InputState>,
    pub description: Entity<TextareaState>,
}

impl CommitDraft {
    fn read(&self, cx: &App) -> CommitText {
        CommitText {
            subject: self.subject.read(cx).value().to_string(),
            description: self.description.read(cx).value().to_string(),
        }
    }
}

struct Completion {
    revision: u64,
    feedback: (bool, String),
}

impl Global for Writes {}

/// Wait for accepted Git commands after the last window has closed.
pub fn drain_writes(cx: &App) -> impl Future<Output = ()> + use<> {
    let pending = cx.try_global::<Writes>().map(|writes| writes.busy.clone());
    async move {
        if let Some(pending) = pending {
            for mut write in pending.into_values() {
                // The completion task drops its only sender after publishing.
                let _ = write.done.changed().await;
            }
        }
    }
}

fn ensure_write_store(cx: &mut App) {
    if !cx.has_global::<Writes>() {
        cx.set_global(Writes::default());
        cx.bind_keys([
            KeyBinding::new("cmd-enter", SubmitCommit, Some("GitCommitForm")),
            KeyBinding::new("escape", CancelCommit, Some("GitCommitForm")),
        ]);
    }
}

pub(super) fn observe(cx: &mut Context<Git>) {
    ensure_write_store(cx);
    cx.observe_global::<Writes>(|view, cx| {
        if let Some(repo) = view.repo.clone()
            && publish(view, &repo, cx).is_some()
        {
            view.refresh(cx);
        }
        cx.notify();
    })
    .detach();
    cx.spawn(async move |view, cx| {
        let mut roots = Vec::new();
        let mut watcher = None;
        let mut refresh = false;
        let mut retry = std::time::Instant::now();
        let mut age = None;
        loop {
            cx.background_executor()
                .timer(Duration::from_millis(500))
                .await;
            let Ok(watch_roots) = view.update(cx, |view, cx| {
                if !view.shown {
                    return None;
                }
                let minutes = view.last_refresh.map(|time| time.elapsed().as_secs() / 60);
                if minutes != age {
                    age = minutes;
                    cx.notify();
                }
                let mut roots = Vec::<(PathBuf, RecursiveMode)>::new();
                if let Some(repo) = &view.repo {
                    for path in [&repo.root, &repo.common_dir, &repo.git_dir] {
                        if !roots.iter().any(|(root, _)| path.starts_with(root)) {
                            roots.push((path.clone(), RecursiveMode::Recursive));
                        }
                    }
                } else {
                    roots.push((view.project.clone(), RecursiveMode::NonRecursive));
                }
                Some(roots)
            }) else {
                break;
            };
            let Some(watch_roots) = watch_roots else {
                continue;
            };
            if roots != watch_roots
                || watcher.is_none() && retry.elapsed() >= Duration::from_secs(3)
            {
                roots = watch_roots;
                let watch_roots = roots.clone();
                let previous = watcher.take();
                watcher = cx
                    .background_executor()
                    .spawn(async move {
                        drop(previous);
                        Changes::new(&watch_roots, |path| !path.ends_with(".DS_Store")).ok()
                    })
                    .await;
                refresh = true;
                retry = std::time::Instant::now();
            }
            refresh |= watcher.as_ref().is_some_and(Changes::take_changed);
            if refresh {
                let _ = view.update(cx, |view, cx| {
                    if view.shown
                        && view.pending.is_none()
                        && view.navigation.is_none()
                        && !view.writing(cx)
                    {
                        refresh = false;
                        view.refresh_requested = false;
                        view.refresh(cx);
                    }
                });
            }
            let _ = view.update(cx, |view, cx| {
                if view.refresh_requested
                    && view.shown
                    && view.pending.is_none()
                    && view.navigation.is_none()
                    && !view.writing(cx)
                {
                    view.refresh_requested = false;
                    view.refresh(cx);
                }
            });
        }
    })
    .detach();
}

pub(super) fn revision(cx: &App) -> u64 {
    cx.global::<Writes>().revision
}

/// Copy the newest result once, including when a view reopens during a write.
pub(super) fn publish(view: &mut Git, repo: &Repository, cx: &mut Context<Git>) -> Option<u64> {
    let writes = cx.global::<Writes>();
    let revision = *writes.completed_repositories.get(&repo.common_dir)?;
    if revision <= view.seen_write {
        return None;
    }
    let feedback = writes
        .finished
        .get(&repo.root)
        .filter(|result| result.revision > view.seen_write)
        .map(|result| result.feedback.clone());
    view.seen_write = revision;
    if let Some(feedback) = feedback {
        view.set_write_feedback(Some(feedback), cx);
    }
    Some(revision)
}

impl Git {
    pub(super) fn writing(&self, cx: &App) -> bool {
        self.writing_label(cx).is_some()
    }

    pub(super) fn writing_label(&self, cx: &App) -> Option<&'static str> {
        let repo = self.repo.as_ref()?;
        cx.global::<Writes>()
            .busy
            .get(&repo.common_dir)
            .map(|write| write.label)
    }

    pub(super) fn set_write_feedback(
        &mut self,
        feedback: Option<(bool, String)>,
        cx: &mut Context<Self>,
    ) {
        self.feedback_expiry = None;
        self.write_feedback = feedback;
        if self
            .write_feedback
            .as_ref()
            .is_some_and(|(error, _)| !error)
        {
            self.feedback_expiry = Some(cx.spawn(async move |view, cx| {
                cx.background_executor().timer(Duration::from_secs(5)).await;
                let _ = view.update(cx, |view, cx| {
                    view.write_feedback = None;
                    view.feedback_expiry = None;
                    cx.notify();
                });
            }));
        }
        cx.notify();
    }

    pub(super) fn commit_form_open(&self) -> bool {
        self.log.is_none() && self.draft_open && self.draft.is_some()
    }

    pub(super) fn cancel_commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.commit_form_open() && !self.writing(cx) {
            self.draft_open = false;
            self.focus.focus(window, cx);
            cx.notify();
        }
    }

    pub(super) fn network_action_hint(&self, command: &str, cx: &App) -> &'static str {
        let Some(repo) = &self.repo else {
            return "Open a Git repository";
        };
        if let Some(action) = self.writing_label(cx) {
            return action;
        }
        if self.loading(Request::Refresh) {
            return "Waiting for Git status";
        }
        if self.change_list.preparing.is_some() {
            return "Preparing Stage…";
        }
        match command {
            "git-fetch" if !repo.has_remotes => "No Git remote configured",
            "git-fetch" if repo.fetch_remote.is_none() => "Configure an upstream for this branch",
            "git-fetch" => "Fetch updates without merging",
            _ if repo.head.name.is_none() => "Check out a branch to use its upstream",
            _ if repo.push_target.is_none() => "Configure a remote upstream for this branch",
            "git-pull" => "Pull from upstream using fast-forward only",
            _ => "Push this branch to its upstream",
        }
    }

    pub(super) fn write_available(&self, command: &str, cx: &App) -> bool {
        let Some(repo) = &self.repo else { return false };
        if self.log.is_some()
            || self.loading(Request::Refresh)
            || self.writing(cx)
            || self.change_list.preparing.is_some()
        {
            return false;
        }
        match command {
            "git-stage" => {
                let targets = self.selection_for_action(Area::Worktree);
                !self.sections.deferred_diff
                    && (targets.len() > 1
                        || targets
                            .first()
                            .is_some_and(|target| self.stage_target_ready(target)))
            }
            "git-unstage" => {
                !self.sections.deferred_diff && !self.selection_for_action(Area::Index).is_empty()
            }
            "git-commit" | "git-submit" => {
                let staged = repo.changes.iter().any(|file| file.area == Area::Index);
                let conflicts = repo.changes.iter().any(|file| file.area == Area::Conflict);
                staged
                    && !conflicts
                    && (command == "git-commit"
                        || self.commit_form_open()
                            && self.draft.as_ref().is_some_and(|draft| {
                                !draft.subject.read(cx).value().trim().is_empty()
                            }))
            }
            "git-fetch" => repo.fetch_remote.is_some(),
            "git-pull" => repo.push_target.is_some(),
            "git-push" => repo.push_urls.is_some(),
            _ => false,
        }
    }

    pub(super) fn write_command(
        &mut self,
        command: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match command {
            "git-commit" => {
                let draft = self.draft.get_or_insert_with(|| {
                    let text = self
                        .repo
                        .as_ref()
                        .and_then(|repo| {
                            cx.global::<Writes>()
                                .rejected_drafts
                                .get(&repo.root)
                                .cloned()
                        })
                        .unwrap_or_default();
                    let subject = cx.new(|cx| {
                        InputState::new(window, cx)
                            .placeholder("Commit message")
                            .default_value(text.subject)
                    });
                    let description = cx.new(|cx| {
                        TextareaState::new(window, cx)
                            .rows(2)
                            .placeholder("Description (optional)")
                            .default_value(text.description)
                    });
                    cx.observe(&subject, |_, _, cx| cx.notify()).detach();
                    cx.observe(&description, |_, _, cx| cx.notify()).detach();
                    CommitDraft {
                        subject,
                        description,
                    }
                });
                self.draft_open = true;
                cx.focus_view(&draft.subject, window);
                cx.notify();
            }
            "git-stage" => {
                self.apply_changes(
                    Area::Worktree,
                    self.selection_for_action(Area::Worktree),
                    window,
                    cx,
                );
            }
            "git-unstage" => {
                self.apply_changes(
                    Area::Index,
                    self.selection_for_action(Area::Index),
                    window,
                    cx,
                );
            }
            "git-fetch" => self.write(Operation::Fetch, cx),
            "git-pull" => self.write(Operation::Pull, cx),
            "git-push" => self.write(Operation::Push, cx),
            _ => {}
        }
    }

    pub(super) fn submit_commit(&mut self, cx: &mut Context<Self>) {
        if self.write_available("git-submit", cx)
            && let Some(draft) = &self.draft
        {
            self.write(Operation::Commit(draft.read(cx).message()), cx);
        }
    }

    fn write(&mut self, operation: Operation, cx: &mut Context<Self>) {
        let Some(repo) = self.repo.clone() else {
            return;
        };
        self.write_on(repo, operation, vec![], cx);
    }

    pub(super) fn write_on(
        &mut self,
        repo: std::sync::Arc<Repository>,
        operation: Operation,
        next: Vec<super::changes::Key>,
        cx: &mut Context<Self>,
    ) {
        let submitted_message = if matches!(operation, Operation::Commit(_)) {
            self.draft.as_ref().map(|draft| draft.read(cx))
        } else {
            None
        };
        let has_message = submitted_message.is_some();
        let view = cx.weak_entity();
        if let Err(error) = schedule_write(
            repo,
            operation,
            None,
            submitted_message,
            move |succeeded, cx| {
                let _ = view.update(cx, |view, cx| {
                    if succeeded && has_message {
                        view.draft = None;
                        view.draft_open = false;
                        cx.notify();
                    }
                    if succeeded && !next.is_empty() {
                        view.change_list.next = next;
                    }
                });
            },
            cx,
        ) {
            self.set_write_feedback(Some((true, format!("{error:#}"))), cx);
        } else {
            self.set_write_feedback(None, cx);
        }
    }
}

pub(super) fn observe_quick<T: 'static>(
    cx: &mut Context<T>,
    observe: impl FnMut(&mut T, &mut Context<T>) + 'static,
) {
    ensure_write_store(cx);
    cx.observe_global::<Writes>(observe).detach();
}

pub(super) fn start_quick_write(
    repo: std::sync::Arc<Repository>,
    project: PathBuf,
    operation: Operation,
    cx: &mut App,
) -> anyhow::Result<()> {
    schedule_write(repo, operation, Some(project), None, |_, _| {}, cx)
}

pub(super) fn quick_feedback(repo: &Repository, cx: &App) -> Option<(bool, String)> {
    let writes = cx.try_global::<Writes>()?;
    writes
        .finished
        .get(&repo.root)
        .map(|result| result.feedback.clone())
}

pub(super) fn quick_busy(repo: &Repository, cx: &App) -> bool {
    cx.try_global::<Writes>()
        .is_some_and(|writes| writes.busy.contains_key(&repo.common_dir))
}

fn schedule_write(
    repo: std::sync::Arc<Repository>,
    operation: Operation,
    project: Option<PathBuf>,
    submitted_message: Option<CommitText>,
    complete: impl FnOnce(bool, &mut App) + 'static,
    cx: &mut App,
) -> anyhow::Result<()> {
    use anyhow::Context as _;
    ensure_write_store(cx);
    let key = repo.common_dir.clone();
    let root = repo.root.clone();
    anyhow::ensure!(
        !quick_busy(&repo, cx),
        "Another Git operation is running in this repository."
    );
    let (label, success) = match &operation {
        Operation::Stage(stage) => (
            "Staging…",
            format!("File staged · {}", stage.path().display()),
        ),
        Operation::StageMany(stages) => ("Staging…", format!("Files staged · {}", stages.len())),
        Operation::Unstage(change) => (
            "Unstaging…",
            format!("File unstaged · {}", change.path.display()),
        ),
        Operation::UnstageMany(changes) => {
            ("Unstaging…", format!("Files unstaged · {}", changes.len()))
        }
        Operation::Commit(_) => ("Committing…", "Commit created".into()),
        Operation::Fetch => ("Fetching…", "Fetch complete".into()),
        Operation::Pull => ("Pulling…", "Pull complete".into()),
        Operation::Push => ("Pushing…", "Push complete".into()),
        Operation::Switch(branch) => (
            "Switching branches…",
            format!("Switched to {}", branch.name),
        ),
    };
    let worker = Worker::start().context("Start Git writer")?;
    let (reply, result) = oneshot::channel();
    worker.submit(async move {
        let _ = reply.send(
            repo.apply_from(project.as_deref().unwrap_or(&repo.root), operation)
                .await,
        );
    })?;
    let (done, completion) = watch::channel(());
    cx.update_global::<Writes, _>(|writes, _| {
        writes.finished.remove(&root);
        writes.busy.insert(
            key.clone(),
            ActiveWrite {
                done: completion,
                label,
            },
        );
    });
    cx.spawn(async move |cx| {
        let result = result.await.unwrap_or_else(|_| {
            Err(anyhow::anyhow!(
                "Git writer stopped. Check the repository before retrying."
            ))
        });
        let succeeded = result.is_ok();
        let feedback = match result {
            Ok(()) => (false, success),
            Err(error) => (true, format!("{error:#}")),
        };
        cx.update(|cx| {
            complete(succeeded, cx);
            cx.update_global::<Writes, _>(|writes, _| {
                writes.busy.remove(&key);
                if let Some(message) = submitted_message {
                    if succeeded {
                        writes.rejected_drafts.remove(&root);
                    } else {
                        writes.rejected_drafts.insert(root.clone(), message);
                    }
                }
                writes.revision += 1;
                writes.completed_repositories.insert(key, writes.revision);
                writes.finished.insert(
                    root,
                    Completion {
                        revision: writes.revision,
                        feedback,
                    },
                );
            })
        });
        drop(done);
    })
    .detach();
    Ok(())
}
