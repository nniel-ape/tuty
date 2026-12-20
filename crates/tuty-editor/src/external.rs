//! Reconcile open editor buffers when the files or their directories change.
use super::{Buffer, Document, Editor, name};
use anyhow::{Context as _, Result, ensure};
use gpui_kit::{
    assets::IconName,
    component::{
        ActiveTheme, Disableable, Sizable, WindowExt,
        button::{Button, ButtonVariants},
        diff::{Diff, DiffFile, DiffState},
    },
    *,
};
use std::{
    io::Write,
    path::PathBuf,
    process::Command,
    sync::Arc,
    time::{Duration, Instant},
};
use tuty_extension::watch::{Changes, RecursiveMode};

#[derive(Debug, PartialEq, Eq)]
pub(super) enum DiskIssue {
    Changed,
    Unavailable(String),
}

impl std::fmt::Display for DiskIssue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Changed => f.write_str("The file changed on disk. Your edits are still open."),
            Self::Unavailable(reason) => write!(f, "The file is unavailable on disk · {reason}"),
        }
    }
}

impl Editor {
    pub(super) fn disk_issue_bar(
        &self,
        buffer: &Buffer,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let label = buffer
            .disk_issue
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_default();
        let available = !buffer.saving && !buffer.input.read(cx).is_composing();
        div()
            .id("editor-disk-issue")
            .test_support()
            .role(Role::Status)
            .aria_label(label.clone())
            .bg(cx.theme().sidebar)
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .text_sm()
            .child(div().flex_1().min_w(px(130.)).child(label.clone()))
            .child(
                Button::new("editor-copy-disk-issue")
                    .ghost()
                    .small()
                    .icon(IconName::Copy)
                    .tooltip("Copy file status")
                    .accessibility_label("Copy file status")
                    .on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(label.clone()))
                    }),
            )
            .child(
                Button::new("editor-reload")
                    .small()
                    .ghost()
                    .label("Reload")
                    .disabled(!available)
                    .on_click(cx.listener(|view, _, window, cx| view.reload_current(window, cx))),
            )
            .child(
                Button::new("editor-save-as")
                    .small()
                    .ghost()
                    .label("Save As")
                    .disabled(!available)
                    .on_click(cx.listener(|view, _, window, cx| view.save_as(window, cx))),
            )
            .child(
                Button::new("editor-compare")
                    .small()
                    .ghost()
                    .label("Compare")
                    .disabled(!available)
                    .on_click(cx.listener(|view, _, window, cx| view.compare_disk(window, cx))),
            )
    }

    fn reload_current(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(buffer) = self.current() else { return };
        let id = buffer.input.entity_id();
        let source = buffer.source.clone();
        let draft = buffer.committed.clone();
        let endings = buffer.endings.clone();
        let confirm = buffer.dirty.then(|| {
            window.prompt(
                PromptLevel::Warning,
                &format!("Reload {} from disk?", name(&source.path)),
                Some("Reloading discards your unsaved edits."),
                &[PromptButton::cancel("Cancel"), PromptButton::new("Reload")],
                cx,
            )
        });
        cx.spawn_in(window, async move |editor, cx| {
            if let Some(confirm) = confirm
                && !matches!(confirm.await, Ok(1))
            {
                return;
            }
            let current = source.clone();
            let result = cx
                .background_executor()
                .spawn(async move { current.read_current() })
                .await;
            let _ = editor.update_in(cx, |view, window, cx| {
                let Some(buffer) = view
                    .documents
                    .iter_mut()
                    .find(|doc| doc.id() == id)
                    .and_then(Document::buffer_mut)
                else {
                    return;
                };
                if buffer.committed != draft
                    || buffer.endings != endings
                    || buffer.saving
                    || buffer.input.read(cx).is_composing()
                    || buffer.source.path != source.path
                    || !Arc::ptr_eq(&buffer.source.original, &source.original)
                {
                    return;
                }
                match result {
                    Ok(current) => {
                        buffer.reload(current, window, cx);
                        view.error = None;
                        view.changed(cx);
                    }
                    Err(error) => {
                        view.error = Some(format!("Reload {} · {error:#}", name(&source.path)));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn save_as(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(buffer) = self.current() else { return };
        let id = buffer.input.entity_id();
        let path = &buffer.source.path;
        let dialog = cx.prompt_for_new_path(
            path.parent().unwrap_or(&self.root),
            path.file_name().and_then(|n| n.to_str()),
        );
        cx.spawn_in(window, async move |editor, cx| match dialog.await {
            Ok(Ok(Some(path))) => {
                let destination = cx
                    .background_executor()
                    .spawn(async move {
                        let directory = path
                            .parent()
                            .context("Missing parent directory")?
                            .canonicalize()?;
                        Ok::<_, anyhow::Error>(
                            directory.join(path.file_name().context("Missing file name")?),
                        )
                    })
                    .await;
                if let Ok(task) = editor.update_in(cx, |view, _, cx| match destination {
                    Ok(path) => view.save_to(id, Some(path), cx),
                    Err(error) => {
                        view.error = Some(format!("Save As · {error:#}"));
                        cx.notify();
                        Task::ready(false)
                    }
                }) {
                    task.await;
                }
            }
            Ok(Err(error)) => {
                let _ = editor.update_in(cx, |view, _, cx| {
                    view.error = Some(format!("Save As · {error:#}"));
                    cx.notify();
                });
            }
            _ => {}
        })
        .detach();
    }

    fn compare_disk(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(buffer) = self.current() else { return };
        let id = buffer.input.entity_id();
        let source = buffer.source.clone();
        let title = format!("{} · Disk → Editor", name(&source.path));
        let draft = buffer.committed.clone();
        let endings = buffer.endings.clone();
        cx.spawn_in(window, async move |editor, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let disk = match source.read_current() {
                        Ok(current) => current.original,
                        Err(error)
                            if error
                                .downcast_ref::<std::io::Error>()
                                .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
                        {
                            Arc::from("")
                        }
                        Err(error) => return Err(error),
                    };
                    let draft = source.encode_draft(draft.to_string(), &endings)?;
                    compare(&disk, &draft)
                })
                .await;
            let _ = editor.update_in(cx, |view, window, cx| {
                if !view.shown || view.document().is_none_or(|doc| doc.id() != id) {
                    return;
                }
                match result {
                    Ok(files) => {
                        let diff =
                            (!files.is_empty()).then(|| cx.new(|cx| DiffState::new(files, cx)));
                        window.open_dialog(cx, move |dialog, _, _| {
                            dialog
                                .title(title.clone())
                                .centered()
                                .width(px(760.))
                                .child(
                                    div().h(px(420.)).min_h_0().min_w_0().child(
                                        diff.as_ref()
                                            .map(|state| {
                                                Diff::new(state)
                                                    .size_full()
                                                    .header_visible(false)
                                                    .into_any_element()
                                            })
                                            .unwrap_or_else(|| {
                                                div().child("No differences").into_any_element()
                                            }),
                                    ),
                                )
                        });
                    }
                    Err(error) => {
                        view.error = Some(format!("Compare · {error:#}"));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn watch_roots(&self) -> Vec<(PathBuf, RecursiveMode)> {
        let mut directories = vec![self.root.clone()];
        directories.extend(self.project.expanded.iter().cloned());
        directories.extend(self.project.git_dirs.iter().cloned());
        for directory in self.documents.iter().filter_map(|doc| doc.path().parent()) {
            directories.push(directory.to_path_buf());
            if !directory.starts_with(&self.root) {
                // Watch the containing directory's entry so removing or
                // replacing it also wakes the editor.
                directories.extend(directory.parent().map(PathBuf::from));
            }
        }
        directories.sort();
        directories.dedup();
        directories
            .into_iter()
            .map(|directory| (directory, RecursiveMode::NonRecursive))
            .collect()
    }

    pub(super) fn observe_disk(&self, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |editor, cx| {
            let mut roots = vec![];
            let mut watcher = None;
            let mut missing = false;
            let mut retry = Instant::now();
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(350))
                    .await;
                let Ok(Some(watch_roots)) =
                    editor.update_in(cx, |view, _, _| view.shown.then(|| view.watch_roots()))
                else {
                    if editor.upgrade().is_none() {
                        break;
                    }
                    continue;
                };
                let retry_missing =
                    (missing || watcher.is_none()) && retry.elapsed() >= Duration::from_secs(3);
                let rewatch = roots != watch_roots || retry_missing;
                if rewatch {
                    roots = watch_roots;
                    let watch_roots = roots.clone();
                    let previous = watcher.take();
                    (watcher, missing) = cx
                        .background_executor()
                        .spawn(async move {
                            drop(previous);
                            let expected = watch_roots.len();
                            let roots = watch_roots
                                .into_iter()
                                .filter(|(path, _)| path.is_dir())
                                .collect::<Vec<_>>();
                            let missing = roots.len() != expected;
                            (
                                Changes::new(&roots, |path| !path.ends_with(".DS_Store")).ok(),
                                missing,
                            )
                        })
                        .await;
                    retry = Instant::now();
                }
                let invalidated = rewatch || watcher.as_ref().is_some_and(Changes::take_changed);
                let Ok(reads) = editor.update_in(cx, |view, _, cx| {
                    if !view.shown {
                        return vec![];
                    }
                    let scan = invalidated || std::mem::take(&mut view.check_disk);
                    if scan {
                        view.refresh_tree(cx);
                    }
                    view.documents
                        .iter()
                        .filter_map(|doc| {
                            let buffer = doc.buffer()?;
                            (scan
                                || buffer.disk_issue == Some(DiskIssue::Changed)
                                    && buffer.can_reload(cx))
                            .then(|| (doc.id(), buffer.source.clone()))
                        })
                        .collect::<Vec<_>>()
                }) else {
                    break;
                };
                if reads.is_empty() {
                    continue;
                }
                let changes = cx
                    .background_executor()
                    .spawn(async move {
                        reads
                            .into_iter()
                            .map(|(id, source)| {
                                let current = source.reread();
                                let parent_missing = current.is_err()
                                    && source.path.parent().is_some_and(|path| !path.is_dir());
                                (id, source, current, parent_missing)
                            })
                            .collect::<Vec<_>>()
                    })
                    .await;
                let _ = editor.update_in(cx, |view, window, cx| {
                    for (id, expected, result, parent_missing) in changes {
                        let Some(buffer) = view
                            .documents
                            .iter_mut()
                            .find(|doc| doc.id() == id)
                            .and_then(Document::buffer_mut)
                        else {
                            continue;
                        };
                        if buffer.source.path != expected.path
                            || !Arc::ptr_eq(&buffer.source.original, &expected.original)
                        {
                            continue;
                        }
                        missing |= parent_missing;
                        buffer.disk_issue = match result {
                            Ok(None) => None,
                            Ok(Some(source)) if buffer.can_reload(cx) => {
                                buffer.reload(source, window, cx);
                                None
                            }
                            Ok(Some(_)) => Some(DiskIssue::Changed),
                            Err(error) => Some(DiskIssue::Unavailable(format!("{error:#}"))),
                        };
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }
}

fn compare(disk: &str, draft: &str) -> Result<Vec<DiffFile>> {
    ensure!(
        disk.len() + draft.len() <= 4 * 1024 * 1024,
        "This comparison exceeds 4 MiB"
    );
    let mut before = tempfile::NamedTempFile::new()?;
    let mut after = tempfile::NamedTempFile::new()?;
    before.write_all(disk.as_bytes())?;
    after.write_all(draft.as_bytes())?;
    let output = Command::new("/usr/bin/diff")
        .args(["-u", "-L", "a/document", "-L", "b/document"])
        .arg(before.path())
        .arg(after.path())
        .output()?;
    match output.status.code() {
        Some(0) => Ok(vec![]),
        Some(1) => DiffFile::parse(std::str::from_utf8(&output.stdout)?).context("Read comparison"),
        _ => anyhow::bail!(
            "Could not compare files · {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ),
    }
}
