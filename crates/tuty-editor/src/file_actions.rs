//! Project tree actions keep filesystem changes and the open document paths in sync.
use super::{Document, Editor, language, name};
use anyhow::{Context as _, Result, ensure};
use gpui_kit::{
    component::{
        ActiveTheme, WindowExt,
        button::Button,
        dialog::DialogEntrance,
        input::{Input, InputEvent, InputState},
        menu::{PopupMenu, PopupMenuItem},
    },
    *,
};
use std::{
    cell::Cell,
    fs,
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
    rc::Rc,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum EntryAction {
    NewFile,
    NewFolder,
    Rename,
}

impl EntryAction {
    fn title(self) -> &'static str {
        match self {
            Self::NewFile => "New File",
            Self::NewFolder => "New Folder",
            Self::Rename => "Rename",
        }
    }
}

enum Mutation {
    Create { path: PathBuf, directory: bool },
    Rename { from: PathBuf, to: PathBuf },
    Trash(PathBuf),
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct EntryIdentity {
    device: u64,
    inode: u64,
}

impl EntryIdentity {
    fn read(path: &Path) -> std::io::Result<Self> {
        let metadata = path.symlink_metadata()?;
        Ok(Self {
            device: metadata.dev(),
            inode: metadata.ino(),
        })
    }
}

fn destination(parent: &Path, value: &str) -> Result<PathBuf> {
    let mut parts = Path::new(value).components();
    ensure!(
        !value.trim().is_empty()
            && !value.contains(['/', '\0'])
            && matches!(parts.next(), Some(Component::Normal(_)))
            && parts.next().is_none(),
        "Enter one file or folder name."
    );
    Ok(parent.join(value))
}

pub(super) fn relocated(path: &Path, old: &Path, new: &Path) -> PathBuf {
    path.strip_prefix(old).map_or_else(
        |_| path.to_path_buf(),
        |tail| {
            if tail.as_os_str().is_empty() {
                new.to_path_buf()
            } else {
                new.join(tail)
            }
        },
    )
}

impl Mutation {
    fn apply(&self, root: &Path, expected: EntryIdentity) -> Result<()> {
        let path = match self {
            Self::Create { path, .. } | Self::Rename { from: path, .. } | Self::Trash(path) => path,
        };
        let parent = path.parent().context("Missing parent directory")?;
        ensure!(
            path != root
                && path.starts_with(root)
                && parent.canonicalize()?.starts_with(root.canonicalize()?),
            "The file must be inside the project."
        );
        let target = if matches!(self, Self::Create { .. }) {
            parent
        } else {
            path
        };
        ensure!(
            EntryIdentity::read(target).is_ok_and(|current| current == expected),
            "The selected file or folder changed. Review the tree and try again."
        );
        match self {
            Self::Create {
                path,
                directory: true,
            } => fs::create_dir(path).context("Create folder"),
            Self::Create {
                path,
                directory: false,
            } => fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)
                .map(|_| ())
                .context("Create file"),
            Self::Rename { from, to } => rename(from, to).context("Rename"),
            Self::Trash(path) => trash(path).context("Move to Trash"),
        }
    }
}

impl Editor {
    pub(super) fn entry_menu(
        &self,
        path: PathBuf,
        directory: bool,
        cx: &Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + use<> {
        let editor = cx.weak_entity();
        let root = self.root.clone();
        let can_change = !self.file_operation;
        move |mut menu, _, _| {
            let parent = if directory {
                path.as_path()
            } else {
                path.parent().unwrap_or(&root)
            };
            for (action, target) in [
                (EntryAction::NewFile, parent),
                (EntryAction::NewFolder, parent),
                (EntryAction::Rename, path.as_path()),
            ] {
                if action == EntryAction::Rename && path == root {
                    continue;
                }
                let editor = editor.clone();
                let target = target.to_path_buf();
                menu = menu.item(
                    PopupMenuItem::new(action.title())
                        .disabled(!can_change)
                        .on_click(move |_, window, cx| {
                            let _ = editor.update(cx, |view, cx| {
                                view.name_entry(action, target.clone(), window, cx)
                            });
                        }),
                );
            }
            if path != root {
                let editor = editor.clone();
                let target = path.clone();
                menu = menu.separator().item(
                    PopupMenuItem::new("Move to Trash")
                        .disabled(!can_change)
                        .on_click(move |_, window, cx| {
                            let _ = editor.update(cx, |view, cx| {
                                view.trash_entry(target.clone(), window, cx)
                            });
                        }),
                );
            }
            let absolute = path.display().to_string();
            let relative = path
                .strip_prefix(&root)
                .ok()
                .filter(|path| !path.as_os_str().is_empty())
                .map_or_else(|| ".".into(), |path| path.display().to_string());
            let target = path.clone();
            let directory = parent.to_path_buf();
            let editor = editor.clone();
            menu.separator()
                .item(PopupMenuItem::new("Copy Path").on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(absolute.clone()));
                }))
                .item(
                    PopupMenuItem::new("Copy Relative Path").on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(relative.clone()));
                    }),
                )
                .item(
                    PopupMenuItem::new("Reveal in Finder").on_click(move |_, _, cx| {
                        cx.reveal_path(&target);
                    }),
                )
                .item(
                    PopupMenuItem::new("Open in Terminal").on_click(move |_, window, cx| {
                        let editor = editor.clone();
                        let directory = directory.clone();
                        window.defer(cx, move |window, cx| {
                            let _ = editor.update(cx, |view, cx| {
                                view.focus_handle(cx).focus(window, cx);
                                cx.emit(tuty_extension::Event::OpenShell(directory));
                            });
                        });
                    }),
                )
        }
    }

    pub(super) fn name_entry(
        &self,
        action: EntryAction,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.inspect_entry(path, window, cx, move |view, path, identity, window, cx| {
            view.name_entry_dialog(action, path, identity, window, cx);
        });
    }

    fn inspect_entry(
        &self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
        ready: impl FnOnce(&mut Self, PathBuf, EntryIdentity, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if self.file_operation {
            return;
        }
        let inspected = path.clone();
        let read = cx
            .background_executor()
            .spawn(async move { EntryIdentity::read(&inspected) });
        cx.spawn_in(window, async move |editor, cx| {
            let result = read.await;
            let _ = editor.update_in(cx, |view, window, cx| {
                if view.shown && !view.file_operation && !window.has_active_dialog(cx) {
                    match result {
                        Ok(identity) => ready(view, path, identity, window, cx),
                        Err(error) => {
                            view.error = Some(format!("Inspect {} · {error}", path.display()));
                            cx.notify();
                        }
                    }
                }
            });
        })
        .detach();
    }

    fn name_entry_dialog(
        &self,
        action: EntryAction,
        path: PathBuf,
        identity: EntryIdentity,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(parent) = (if action == EntryAction::Rename {
            path.parent()
        } else {
            Some(path.as_path())
        }) else {
            return;
        };
        let parent = parent.to_path_buf();
        let initial = if action == EntryAction::Rename {
            name(&path)
        } else {
            String::new()
        };
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Name")
                .default_value(initial)
        });
        let error = cx.new(|_| None::<String>);
        let error_state = error.clone();
        let weak = cx.weak_entity();
        let accepted = Rc::new(Cell::new(false));
        let apply =
            move |input: &Entity<InputState>, window: &mut Window, cx: &mut App| match destination(
                &parent,
                input.read(cx).value().as_str(),
            ) {
                Ok(to) => {
                    if accepted.replace(true) {
                        return;
                    }
                    let mutation = match action {
                        EntryAction::Rename if path == to => {
                            window.close_dialog(cx);
                            return;
                        }
                        EntryAction::Rename => Mutation::Rename {
                            from: path.clone(),
                            to,
                        },
                        _ => Mutation::Create {
                            path: to,
                            directory: action == EntryAction::NewFolder,
                        },
                    };
                    window.close_dialog(cx);
                    let _ = weak.update(cx, |view, cx| {
                        view.focus_handle(cx).focus(window, cx);
                        view.mutate_tree(mutation, identity, window, cx);
                    });
                }
                Err(error) => {
                    error_state.update(cx, |message, cx| {
                        *message = Some(error.to_string());
                        cx.notify();
                    });
                }
            };
        let enter = apply.clone();
        cx.subscribe_in(
            &input,
            window,
            move |_, field, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let enter = enter.clone();
                    let field = field.clone();
                    window.defer(cx, move |window, cx| enter(&field, window, cx));
                }
            },
        )
        .detach();
        window.open_dialog(cx, move |dialog, _, cx| {
            let input_for_button = input.clone();
            let input_for_enter = input.clone();
            let apply = apply.clone();
            let submit_on_enter = apply.clone();
            dialog
                .title(action.title())
                .width(px(360.))
                .centered()
                .entrance(DialogEntrance::None)
                .on_ok(move |_, window, cx| {
                    let submit = submit_on_enter.clone();
                    let input = input_for_enter.clone();
                    window.defer(cx, move |window, cx| submit(&input, window, cx));
                    false
                })
                .child(Input::new(&input).aria_label("Name"))
                .children(error.read(cx).as_ref().map(|message| {
                    div()
                        .text_sm()
                        .text_color(cx.theme().danger)
                        .child(message.clone())
                }))
                .footer(
                    Button::new("editor-entry-confirm")
                        .label(if action == EntryAction::Rename {
                            "Rename"
                        } else {
                            "Create"
                        })
                        .on_click(move |_, window, cx| apply(&input_for_button, window, cx)),
                )
        });
    }

    fn trash_entry(&self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.inspect_entry(path, window, cx, Self::confirm_trash);
    }

    fn confirm_trash(
        &mut self,
        path: PathBuf,
        identity: EntryIdentity,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let drafts = self
            .documents
            .iter()
            .filter_map(Document::buffer)
            .any(|buffer| buffer.source.path.starts_with(&path) && buffer.dirty);
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Move {} to Trash?", name(&path)),
            drafts.then_some("Unsaved edits will stay open in Editor."),
            &[
                PromptButton::cancel("Cancel"),
                PromptButton::new("Move to Trash"),
            ],
            cx,
        );
        cx.spawn_in(window, async move |editor, cx| {
            if !matches!(answer.await, Ok(1)) {
                return;
            }
            let _ = editor.update_in(cx, |view, window, cx| {
                view.mutate_tree(Mutation::Trash(path), identity, window, cx)
            });
        })
        .detach();
    }

    fn mutate_tree(
        &mut self,
        mutation: Mutation,
        identity: EntryIdentity,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.file_operation
            || self
                .documents
                .iter()
                .filter_map(Document::buffer)
                .any(|buffer| buffer.saving || buffer.input.read(cx).is_composing())
        {
            self.error = Some("Finish saving or composing text before changing files.".into());
            cx.notify();
            return;
        }
        let destination = match &mutation {
            Mutation::Create { path, .. } | Mutation::Rename { to: path, .. } => Some(path),
            Mutation::Trash(_) => None,
        };
        if let Some(path) = destination
            && self
                .documents
                .iter()
                .any(|doc| doc.path().starts_with(path))
        {
            self.error = Some(format!("{} is already open in Editor.", path.display()));
            cx.notify();
            return;
        }
        self.loading = None;
        self.file_operation = true;
        self.error = None;
        let root = self.root.clone();
        let renamed_documents = match &mutation {
            Mutation::Rename { from, .. } => self
                .documents
                .iter()
                .filter_map(Document::buffer)
                .filter(|buffer| buffer.source.path.starts_with(from))
                .map(|buffer| buffer.source.path.clone())
                .collect::<Vec<_>>(),
            _ => vec![],
        };
        let work = cx.background_executor().spawn(async move {
            let result = mutation.apply(&root, identity).map(|()| {
                if let Mutation::Rename { from, to } = &mutation {
                    renamed_documents
                        .into_iter()
                        .map(|old| {
                            let path = relocated(&old, from, to);
                            let project = super::lsp::Project::discover(&path, &root);
                            (old, project)
                        })
                        .collect()
                } else {
                    vec![]
                }
            });
            (mutation, result)
        });
        cx.spawn_in(window, async move |editor, cx| {
            let (mutation, result) = work.await;
            let _ = editor.update_in(cx, |view, window, cx| {
                view.file_operation = false;
                let projects = match result {
                    Err(error) => {
                        view.error = Some(format!("{error:#}"));
                        cx.notify();
                        return;
                    }
                    Ok(projects) => projects,
                };
                match mutation {
                    Mutation::Create { path, directory } => {
                        if !directory {
                            view.open(path.clone().into(), window, cx);
                        }
                        view.reveal_file(&path, cx);
                    }
                    Mutation::Rename { from, to } => {
                        let focused = view.focus.contains_focused(window, cx);
                        view.relocate_documents(&from, &to, projects, cx);
                        if focused {
                            view.focus_handle(cx).focus(window, cx);
                        }
                        view.reveal_file(&to, cx);
                    }
                    Mutation::Trash(path) => {
                        let current = view.document().map(Document::id);
                        let index = view.active.unwrap_or_default();
                        view.documents.retain(|doc| {
                            !doc.path().starts_with(&path)
                                || doc.buffer().is_some_and(|buffer| {
                                    buffer.input.read(cx).is_composing() || buffer.modified()
                                })
                        });
                        view.active = view
                            .documents
                            .iter()
                            .position(|doc| Some(doc.id()) == current)
                            .or_else(|| {
                                view.documents
                                    .len()
                                    .checked_sub(1)
                                    .map(|last| index.min(last))
                            });
                        view.project
                            .expanded
                            .retain(|directory| !directory.starts_with(&path));
                        view.project.tree_cursor = None;
                        view.tree_focus.focus(window, cx);
                    }
                }
                view.check_disk = true;
                view.refresh_tree(cx);
                view.changed(cx);
            });
        })
        .detach();
    }

    fn relocate_documents(
        &mut self,
        from: &Path,
        to: &Path,
        mut projects: Vec<(PathBuf, Option<super::lsp::Project>)>,
        cx: &mut Context<Self>,
    ) {
        let mut rebind = vec![];
        for doc in self
            .documents
            .iter_mut()
            .filter(|doc| doc.path().starts_with(from))
        {
            let path = relocated(doc.path(), from, to);
            match doc {
                Document::Text(buffer) => {
                    if let Some(pos) = projects
                        .iter()
                        .position(|(old, _)| old == &buffer.source.path)
                    {
                        buffer.source.project = projects.swap_remove(pos).1;
                    }
                    buffer.source.path = path;
                    if language(&buffer.source.path) != "markdown" {
                        buffer.markdown = None;
                    }
                    buffer.input.update(cx, |state, cx| {
                        state.set_highlighter(language(&buffer.source.path), cx)
                    });
                    rebind.push((buffer.source.clone(), buffer.input.clone()));
                }
                Document::Media(old, preview) => {
                    preview.update(cx, |view, cx| view.relocate(path.clone(), cx));
                    *old = path;
                }
            }
        }
        for (source, input) in rebind {
            let binding = self.attach_server(&source, &input, cx);
            if let Some(buffer) = self
                .documents
                .iter_mut()
                .filter_map(Document::buffer_mut)
                .find(|b| b.input == input)
            {
                buffer.lsp = binding;
            }
        }
        self.navigation.relocate(from, to);
        for path in &mut self.tab_state.recent_files {
            *path = relocated(path, from, to);
        }
        for closed in &mut self.tab_state.closed {
            closed.location.relocate(from, to);
        }
        self.project.expanded = self
            .project
            .expanded
            .drain()
            .map(|path| relocated(&path, from, to))
            .collect();
    }
}

#[cfg(target_os = "macos")]
fn rename(from: &Path, to: &Path) -> Result<()> {
    use nix::libc;
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let from = CString::new(from.as_os_str().as_bytes())?;
    let to = CString::new(to.as_os_str().as_bytes())?;
    // SAFETY: Both pointers reference terminated paths for the duration of the call.
    let status = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) };
    if status == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error().into())
    }
}

#[cfg(target_os = "macos")]
fn trash(path: &Path) -> Result<()> {
    use objc2_foundation::{NSFileManager, NSURL};
    use std::{ffi::CString, os::unix::ffi::OsStrExt, ptr::NonNull};
    let is_dir = path.symlink_metadata()?.is_dir();
    let path = CString::new(path.as_os_str().as_bytes())?;
    objc2::rc::autoreleasepool(|_| {
        // SAFETY: The CString is non-null and lasts through URL construction.
        let url = unsafe {
            NSURL::fileURLWithFileSystemRepresentation_isDirectory_relativeToURL(
                NonNull::new(path.as_ptr().cast_mut()).expect("CString has a pointer"),
                is_dir,
                None,
            )
        };
        NSFileManager::defaultManager()
            .trashItemAtURL_resultingItemURL_error(&url, None)
            .map_err(|error| anyhow::anyhow!("{error}"))
    })
}

#[cfg(not(target_os = "macos"))]
fn rename(_: &Path, _: &Path) -> Result<()> {
    anyhow::bail!("Renaming project files requires macOS.")
}

#[cfg(not(target_os = "macos"))]
fn trash(_: &Path) -> Result<()> {
    anyhow::bail!("Moving files to Trash requires macOS.")
}

#[cfg(test)]
mod tests {
    use super::{EntryIdentity, Mutation, destination};
    use std::{fs, path::Path};

    #[test]
    fn new_paths_accept_one_name_without_escaping_the_folder() {
        let parent = Path::new("/project");
        assert_eq!(
            destination(parent, "hello world.rs").unwrap(),
            parent.join("hello world.rs")
        );
        for invalid in ["", " ", ".", "..", "a/../b", "/tmp/b", "dir/", "a\0b"] {
            assert!(destination(parent, invalid).is_err(), "{invalid:?}");
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn create_and_rename_refuse_to_replace_an_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("first");
        let second = dir.path().join("second");
        fs::write(&first, "draft").unwrap();
        fs::write(&second, "existing").unwrap();
        assert!(
            Mutation::Create {
                path: second.clone(),
                directory: false
            }
            .apply(dir.path(), EntryIdentity::read(dir.path()).unwrap())
            .is_err()
        );
        assert!(
            Mutation::Rename {
                from: first.clone(),
                to: second.clone()
            }
            .apply(dir.path(), EntryIdentity::read(&first).unwrap())
            .is_err()
        );
        assert_eq!(fs::read_to_string(first).unwrap(), "draft");
        assert_eq!(fs::read_to_string(second).unwrap(), "existing");
    }

    #[test]
    fn pending_rename_and_trash_reject_a_replaced_source() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old");
        let moved = dir.path().join("moved");
        let renamed = dir.path().join("renamed");
        fs::write(&path, "first").unwrap();
        let identity = EntryIdentity::read(&path).unwrap();
        fs::rename(&path, &moved).unwrap();
        fs::write(&path, "replacement").unwrap();
        for mutation in [
            Mutation::Rename {
                from: path.clone(),
                to: renamed.clone(),
            },
            Mutation::Trash(path.clone()),
        ] {
            let error = mutation.apply(dir.path(), identity).unwrap_err();
            assert!(error.to_string().contains("changed"));
        }
        assert_eq!(fs::read_to_string(moved).unwrap(), "first");
        assert_eq!(fs::read_to_string(path).unwrap(), "replacement");
        assert!(!renamed.exists());
    }
}
