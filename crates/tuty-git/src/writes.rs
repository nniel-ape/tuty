//! Coordinate accepted writes across views in the application.
use super::{
    Area, Git, Request, Worker,
    repository::{Operation, Repository, write_stamp},
};
use gpui_kit::{component::input::InputState, *};
use std::{collections::HashMap, path::PathBuf, time::Duration};
use tokio::sync::{oneshot, watch};

#[derive(Default)]
struct Writes {
    busy: HashMap<PathBuf, watch::Receiver<()>>,
    finished: HashMap<PathBuf, Completion>,
    revision: u64,
    rejected_drafts: HashMap<PathBuf, String>,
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
            for mut completion in pending.into_values() {
                // The completion task drops its only sender after publishing.
                let _ = completion.changed().await;
            }
        }
    }
}

pub(super) fn observe(cx: &mut Context<Git>) {
    if !cx.has_global::<Writes>() {
        cx.set_global(Writes::default());
    }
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
        loop {
            cx.background_executor()
                .timer(Duration::from_millis(500))
                .await;
            let Ok(repo) = view.update(cx, |view, _| {
                view.repo
                    .clone()
                    .filter(|_| view.shown && !view.loading(Request::Refresh))
            }) else {
                break;
            };
            let Some(repo) = repo else { continue };
            let directory = repo.common_dir.clone();
            let stamp = cx
                .background_executor()
                .spawn(async move { write_stamp(&directory) })
                .await;
            if stamp != repo.write_stamp {
                let _ = view.update(cx, |view, cx| {
                    if view.shown
                        && view
                            .repo
                            .as_ref()
                            .is_some_and(|current| std::sync::Arc::ptr_eq(current, &repo))
                        && !view.loading(Request::Refresh)
                    {
                        view.refresh(cx);
                    }
                });
            }
        }
    })
    .detach();
}

pub(super) fn revision(cx: &App) -> u64 {
    cx.global::<Writes>().revision
}

/// Copy the newest result once, including when a view reopens during a write.
pub(super) fn publish(view: &mut Git, repo: &Repository, cx: &App) -> Option<u64> {
    let result = cx.global::<Writes>().finished.get(&repo.common_dir)?;
    if result.revision <= view.seen_write {
        return None;
    }
    view.seen_write = result.revision;
    view.write_feedback = Some(result.feedback.clone());
    Some(result.revision)
}

impl Git {
    pub(super) fn writing(&self, cx: &App) -> bool {
        self.repo
            .as_ref()
            .is_some_and(|repo| cx.global::<Writes>().busy.contains_key(&repo.common_dir))
    }

    pub(super) fn write_available(&self, command: &str, cx: &App) -> bool {
        let Some(repo) = &self.repo else { return false };
        if self.log.is_some() || self.loading(Request::Refresh) || self.writing(cx) {
            return false;
        }
        match command {
            "git-stage" => self
                .current()
                .is_some_and(|file| file.area == Area::Worktree),
            "git-unstage" => self.current().is_some_and(|file| file.area == Area::Index),
            "git-commit" => {
                repo.changes.iter().any(|file| file.area == Area::Index)
                    && !repo.changes.iter().any(|file| file.area == Area::Conflict)
            }
            "git-pull" | "git-push" => repo.push_target.is_some(),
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
                    let message = self
                        .repo
                        .as_ref()
                        .and_then(|repo| {
                            cx.global::<Writes>()
                                .rejected_drafts
                                .get(&repo.root)
                                .cloned()
                        })
                        .unwrap_or_default();
                    let draft = cx.new(|cx| {
                        InputState::new(window, cx)
                            .placeholder("Commit message")
                            .default_value(message)
                    });
                    cx.observe(&draft, |_, _, cx| cx.notify()).detach();
                    draft
                });
                cx.focus_view(draft, window);
            }
            "git-stage" | "git-unstage" => {
                if let Some(file) = self.current().cloned() {
                    let operation = if command == "git-stage" {
                        Operation::Stage(file)
                    } else {
                        Operation::Unstage(file)
                    };
                    self.write(operation, cx);
                }
            }
            "git-pull" => self.write(Operation::Pull, cx),
            "git-push" => self.write(Operation::Push, cx),
            _ => {}
        }
    }

    pub(super) fn submit_commit(&mut self, cx: &mut Context<Self>) {
        if self.write_available("git-commit", cx)
            && let Some(draft) = &self.draft
        {
            let message = draft.read(cx).value().to_string();
            if !message.trim().is_empty() {
                self.write(Operation::Commit(message), cx);
            }
        }
    }

    fn write(&mut self, operation: Operation, cx: &mut Context<Self>) {
        let Some(repo) = self.repo.clone() else {
            return;
        };
        let key = repo.common_dir.clone();
        let root = repo.root.clone();
        let submitted_message = match &operation {
            Operation::Commit(message) => Some(message.clone()),
            _ => None,
        };
        let success = match operation {
            Operation::Stage(_) => "File staged",
            Operation::Unstage(_) => "File unstaged",
            Operation::Commit(_) => "Commit created",
            Operation::Pull => "Pull complete",
            Operation::Push => "Push complete",
        };
        let worker = match Worker::start() {
            Ok(worker) => worker,
            Err(error) => {
                self.write_feedback = Some((true, format!("Start Git writer: {error:#}")));
                cx.notify();
                return;
            }
        };
        let (reply, result) = oneshot::channel();
        if let Err(error) = worker.submit(async move {
            let _ = reply.send(repo.apply(operation).await);
        }) {
            self.write_feedback = Some((true, error.to_string()));
            cx.notify();
            return;
        }
        let (done, completion) = watch::channel(());
        cx.update_global::<Writes, _>(|writes, _| {
            writes.busy.insert(key.clone(), completion);
        });
        self.write_feedback = None;
        cx.spawn(async move |view, cx| {
            let result = result.await.unwrap_or_else(|_| {
                Err(anyhow::anyhow!(
                    "Git writer stopped. Check the repository before retrying."
                ))
            });
            if submitted_message.is_some() && result.is_ok() {
                let _ = view.update(cx, |view, cx| {
                    view.draft = None;
                    cx.notify();
                });
            }
            let succeeded = result.is_ok();
            let feedback = match result {
                Ok(()) => (false, success.into()),
                Err(error) => (true, format!("{error:#}")),
            };
            cx.update(|cx| {
                cx.update_global::<Writes, _>(|writes, _| {
                    writes.busy.remove(&key);
                    if let Some(message) = submitted_message {
                        if succeeded {
                            writes.rejected_drafts.remove(&root);
                        } else {
                            writes.rejected_drafts.insert(root, message);
                        }
                    }
                    writes.revision += 1;
                    writes.finished.insert(
                        key,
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
    }
}
