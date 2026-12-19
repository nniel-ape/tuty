//! GPUI providers share a language server across the open files of a project.
mod transport;

use super::{Document, Editor, EditorState, Position, Rope, RopeExt, language};
use anyhow::{Result, anyhow};
use gpui_kit::{
    component::{
        ActiveTheme,
        input::{DefinitionProvider, GoToDefinition, HoverProvider},
    },
    prelude::FluentBuilder,
    *,
};
use lsp_types::{Diagnostic, DiagnosticSeverity, GotoDefinitionResponse, Hover, LocationLink};
use std::{
    cell::{Cell, RefCell},
    ffi::OsString,
    path::{Path, PathBuf},
    rc::{Rc, Weak},
    time::Duration,
};
use tokio::sync::{oneshot, watch};
use transport::{Request, Sender, Snapshot, Update};
use url::Url;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Project {
    root: PathBuf,
    language: &'static str,
}

impl Project {
    /// Resolve on the file-loading worker. In particular, avoid indexing the home
    /// directory when the user follows a link from an unrelated shell.
    pub fn discover(path: &Path, workspace: &Path) -> Option<Self> {
        let language = language(path);
        let manifest = match language {
            "rust" => "Cargo.toml",
            "go" => "go.mod",
            _ => return None,
        };
        let mut nearest = None;
        for dir in path
            .parent()?
            .ancestors()
            .take_while(|p| p.starts_with(workspace))
        {
            let file = dir.join(manifest);
            if file.is_file() {
                nearest.get_or_insert(dir);
                // A Cargo workspace should not get a separate analyzer for every member.
                if language == "rust"
                    && file.metadata().is_ok_and(|m| m.len() <= 512 * 1024)
                    && let Ok(text) = std::fs::read_to_string(file)
                    && let Ok(table) = text.parse::<toml::Table>()
                    && table.contains_key("workspace")
                {
                    nearest = Some(dir);
                    break;
                }
            }
            if language == "go" && dir.join("go.work").is_file() {
                nearest = Some(dir);
                break;
            }
        }
        Some(Self {
            root: nearest?.into(),
            language,
        })
    }

    fn server(&self) -> &'static str {
        if self.language == "rust" {
            "rust-analyzer"
        } else {
            "gopls"
        }
    }

    fn executable(&self) -> OsString {
        let key = if self.language == "rust" {
            "TUTY_RUST_ANALYZER"
        } else {
            "TUTY_GOPLS"
        };
        std::env::var_os(key).unwrap_or_else(|| self.server().into())
    }
}

/// GPUI's public Position columns count Unicode scalar values. LSP defaults to
/// UTF-16 code units, even where an identifier follows an astral character.
fn position(text: &Rope, offset: usize) -> Position {
    let point = text.offset_to_point(offset);
    let start = text.line_start_offset(point.row);
    let column =
        text.offset_to_offset_utf16(start + point.column) - text.offset_to_offset_utf16(start);
    Position::new(point.row as u32, column as u32)
}

pub(super) fn scalar(text: &Rope, at: Position) -> Position {
    let row = (at.line as usize).min(text.lines_len().saturating_sub(1));
    let line = text.slice_line(row);
    let units = (at.character as usize).min(line.len_utf16());
    let offset = line.utf16_to_byte_idx(units);
    Position::new(row as u32, line.byte_to_char_idx(offset) as u32)
}

fn convert(text: &Rope, range: &mut lsp_types::Range) {
    range.start = scalar(text, range.start);
    range.end = scalar(text, range.end).max(range.start);
}

enum Status {
    Starting,
    Ready,
    Failed(String),
}

/// Each worker owns a receiver until its child is reaped. This includes
/// retired workers that are still shutting down after a server restart.
#[derive(Default)]
struct Workers(watch::Sender<bool>);
impl Global for Workers {}

/// Called after the last window closes and before the process exits.
pub fn shutdown_language_servers(cx: &App) -> impl Future<Output = ()> + use<> {
    let shutdown = cx.try_global::<Workers>().map(|workers| workers.0.clone());
    async move {
        if let Some(shutdown) = shutdown {
            shutdown.send_replace(true);
            shutdown.closed().await;
        }
    }
}

struct Service {
    project: Project,
    status: Rc<RefCell<Status>>,
    sender: Sender,
    sequence: Cell<i32>,
    _updates: Task<()>,
}

impl Service {
    fn start(project: Project, cx: &mut Context<Editor>) -> Rc<Self> {
        let quit = cx.default_global::<Workers>().0.subscribe();
        let (sender, mut receiver) = transport::start(project.clone(), quit);
        let status = Rc::new(RefCell::new(Status::Starting));
        let current = status.clone();
        let updates = cx.spawn(async move |editor, cx| {
            while let Some(event) = receiver.recv().await {
                if editor
                    .update(cx, |editor, cx| {
                        match event {
                            Update::Ready => {
                                // A queue error during initialization requires a restart even if
                                // the server subsequently completes its handshake.
                                if matches!(*current.borrow(), Status::Starting) {
                                    *current.borrow_mut() = Status::Ready;
                                }
                            }
                            Update::Failed(message) => {
                                *current.borrow_mut() = Status::Failed(message)
                            }
                            Update::Diagnostics(path, version, mut diagnostics) => {
                                if let Some(buffer) = editor
                                    .documents
                                    .iter_mut()
                                    .filter_map(Document::buffer_mut)
                                    .find(|b| b.source.path == path)
                                    && let Some(binding) = buffer.lsp.as_mut()
                                    && Rc::ptr_eq(&current, &binding.server.status)
                                    && binding.provider.snapshot.borrow().version == version
                                    && !buffer.input.read(cx).is_composing()
                                    && (!buffer.saving
                                        || binding.provider.snapshot.borrow().text
                                            == buffer.committed)
                                {
                                    // rust-analyzer combines fresh parser diagnostics with the
                                    // last on-disk cargo check until the next successful save.
                                    if buffer.dirty && binding.server.project.language == "rust" {
                                        diagnostics
                                            .retain(|d| d.source.as_deref() != Some("rustc"));
                                    }
                                    binding.publish(&buffer.input, diagnostics, cx);
                                }
                            }
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        Rc::new(Self {
            project,
            status,
            sender,
            sequence: Cell::new(0),
            _updates: updates,
        })
    }

    fn version(&self) -> i32 {
        let version = self.sequence.get().wrapping_add(1);
        self.sequence.set(version);
        version
    }

    fn send(&self, request: Request) {
        if self.sender.try_send(request).is_err()
            && !matches!(*self.status.borrow(), Status::Failed(_))
        {
            *self.status.borrow_mut() =
                Status::Failed("Language server stopped responding. Click to restart.".into());
        }
    }
}

struct Provider {
    server: Weak<Service>,
    snapshot: RefCell<Snapshot>,
}

impl Provider {
    fn query(
        &self,
        method: &'static str,
        text: &Rope,
        offset: usize,
    ) -> Result<oneshot::Receiver<Result<serde_json::Value>>> {
        // A delayed mouse hover may supply a rope captured before the last edit.
        // Never pair that stale text (or its offset) with a newer version.
        let doc = self.snapshot.borrow();
        anyhow::ensure!(&doc.text == text, "Document changed before the request");
        let (send, receive) = oneshot::channel();
        let server = self
            .server
            .upgrade()
            .ok_or_else(|| anyhow!("Language server stopped"))?;
        server
            .sender
            .try_send(Request::Query(
                doc.clone(),
                method,
                position(text, offset),
                send,
            ))
            .map_err(|_| anyhow!("Language server is busy or stopped"))?;
        Ok(receive)
    }
}

impl HoverProvider for Provider {
    fn hover(
        &self,
        text: &Rope,
        offset: usize,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Option<Hover>>> {
        let reply = self.query("textDocument/hover", text, offset);
        let text = text.clone();
        cx.background_executor().spawn(async move {
            let mut hover: Option<Hover> = serde_json::from_value(reply?.await??)?;
            if let Some(range) = hover.as_mut().and_then(|h| h.range.as_mut()) {
                convert(&text, range);
            }
            Ok(hover)
        })
    }
}

impl DefinitionProvider for Provider {
    fn definitions(
        &self,
        text: &Rope,
        offset: usize,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<LocationLink>>> {
        let reply = self.query("textDocument/definition", text, offset);
        let text = text.clone();
        cx.background_executor().spawn(async move {
            let response = serde_json::from_value(reply?.await??)?;
            let link = |loc: lsp_types::Location| LocationLink {
                origin_selection_range: None,
                target_uri: loc.uri,
                target_range: loc.range,
                target_selection_range: loc.range,
            };
            let mut links = match response {
                Some(GotoDefinitionResponse::Scalar(loc)) => vec![link(loc)],
                Some(GotoDefinitionResponse::Array(items)) => items.into_iter().map(link).collect(),
                Some(GotoDefinitionResponse::Link(links)) => links,
                None => vec![],
            };
            for location in &mut links {
                if let Some(range) = location.origin_selection_range.as_mut() {
                    convert(&text, range);
                }
            }
            Ok(links)
        })
    }
}

pub(super) struct Binding {
    server: Rc<Service>,
    provider: Rc<Provider>,
    diagnostics: Vec<Diagnostic>,
    show_issues: bool,
    issues_scroll: UniformListScrollHandle,
    debounce: Option<Task<()>>,
}

impl Drop for Binding {
    fn drop(&mut self) {
        self.server
            .send(Request::Close(self.provider.snapshot.borrow().uri.clone()));
    }
}

impl Binding {
    fn attach(
        path: &Path,
        server: Rc<Service>,
        input: &Entity<EditorState>,
        cx: &mut Context<Editor>,
    ) -> Option<Self> {
        let provider = Rc::new(Provider {
            server: Rc::downgrade(&server),
            snapshot: RefCell::new(Snapshot {
                uri: Url::from_file_path(path).ok()?.into(),
                version: server.version(),
                text: input.read(cx).text().clone(),
            }),
        });
        let editor = cx.weak_entity();
        let origin = Rc::downgrade(&provider);
        input.update(cx, |state, cx| {
            state.clear_hover_state(cx);
            // The component also owns a pending keyboard definition task.
            // Replace the entire LSP state to cancel it before installing new providers.
            let lsp = state.lsp_mut();
            *lsp = Default::default();
            lsp.hover_provider = Some(provider.clone());
            lsp.definition_provider = Some(provider.clone());
            lsp.show_document = Some(Rc::new(move |params, window, cx| {
                let Some(path) = Url::parse(params.uri.as_str())
                    .ok()
                    .and_then(|url| url.to_file_path().ok())
                else {
                    return true;
                };
                let editor = editor.clone();
                let origin = origin.clone();
                let target = params.selection.map(|s| s.start);
                // Called inside an editor-state update, including same-file navigation.
                window.defer(cx, move |window, cx| {
                    let _ = editor.update(cx, |v, cx| {
                        if let Some(current) = v.current().and_then(|b| b.lsp.as_ref())
                            && origin.ptr_eq(&Rc::downgrade(&current.provider))
                        {
                            v.open_document(path.into(), target, window, cx);
                        }
                    });
                });
                true
            }));
            cx.notify();
        });
        Some(Self {
            server,
            provider,
            diagnostics: vec![],
            show_issues: false,
            issues_scroll: UniformListScrollHandle::new(),
            debounce: None,
        })
    }

    fn snapshot(&self) -> Snapshot {
        self.provider.snapshot.borrow().clone()
    }

    pub fn ready(&self) -> bool {
        matches!(*self.server.status.borrow(), Status::Ready)
    }

    pub fn has_diagnostics(&self) -> bool {
        !self.diagnostics.is_empty()
    }

    pub fn change(
        &mut self,
        input: &Entity<EditorState>,
        committed: &Rope,
        saving: bool,
        cx: &mut Context<Editor>,
    ) {
        input.update(cx, |state, cx| state.clear_hover_state(cx));
        if !self.diagnostics.is_empty() {
            self.publish(input, vec![], cx);
        }
        // Keep the write's revision until didSave. Servers like gopls check the
        // saved text against their overlay. Only then send the newer edits.
        if saving {
            return;
        }
        let mut current = self.provider.snapshot.borrow_mut();
        current.version = self.server.version();
        current.text = committed.clone();
        let snapshot = current.clone();
        let server = self.server.clone();
        let timer = cx.background_executor().timer(Duration::from_millis(140));
        self.debounce = Some(cx.spawn(async move |_, _| {
            timer.await;
            server.send(Request::Sync(snapshot));
        }));
    }

    pub fn finish_save(
        &mut self,
        input: &Entity<EditorState>,
        committed: &Rope,
        success: bool,
        cx: &mut Context<Editor>,
    ) {
        if success {
            self.debounce = None;
            self.server.send(Request::Save(self.snapshot()));
        }
        if &self.provider.snapshot.borrow().text != committed {
            self.change(input, committed, false, cx);
        }
    }

    fn publish(
        &mut self,
        input: &Entity<EditorState>,
        mut diagnostics: Vec<Diagnostic>,
        cx: &mut App,
    ) {
        input.update(cx, |state, cx| {
            let text = state.text().clone();
            for diag in &mut diagnostics {
                convert(&text, &mut diag.range);
            }
            diagnostics.sort_by_key(|diag| diag.range.start);
            if let Some(set) = state.diagnostics_mut() {
                set.reset(&text);
                set.extend(diagnostics.iter().cloned());
            }
            cx.notify();
        });
        self.diagnostics = diagnostics;
    }
}

impl Editor {
    pub(super) fn attach_server(
        &self,
        source: &super::Source,
        input: &Entity<EditorState>,
        cx: &mut Context<Self>,
    ) -> Option<Binding> {
        let project = source.project.as_ref()?;
        let server = self
            .documents
            .iter()
            .filter_map(Document::buffer)
            .filter_map(|b| b.lsp.as_ref())
            .find(|b| &b.server.project == project)
            .map(|b| b.server.clone())
            .unwrap_or_else(|| Service::start(project.clone(), cx));
        let binding = Binding::attach(&source.path, server, input, cx)?;
        binding.server.send(Request::Sync(binding.snapshot()));
        Some(binding)
    }

    fn restart(&mut self, cx: &mut Context<Self>) {
        let Some(binding) = self.current().and_then(|b| b.lsp.as_ref()) else {
            return;
        };
        let old = binding.server.clone();
        let server = Service::start(old.project.clone(), cx);
        self.rebind(old, server, cx);
    }

    fn rebind(&mut self, old: Rc<Service>, server: Rc<Service>, cx: &mut Context<Self>) {
        let mut documents = Vec::new();
        for b in self.documents.iter_mut().filter_map(Document::buffer_mut) {
            if let Some(previous) = &b.lsp
                && Rc::ptr_eq(&previous.server, &old)
                && let Some(mut binding) =
                    Binding::attach(&b.source.path, server.clone(), &b.input, cx)
            {
                binding.provider.snapshot.borrow_mut().text = if b.saving {
                    previous.snapshot().text
                } else {
                    b.committed.clone()
                };
                documents.push(binding.snapshot());
                binding.publish(&b.input, vec![], cx);
                b.lsp = Some(binding);
            }
        }
        // Reopening a project must fit in the bounded queue even before initialize returns.
        server.send(Request::Reopen(documents));
        cx.notify();
    }

    pub(super) fn language_action(
        &mut self,
        command: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(buffer) = self.current_mut() else {
            return;
        };
        let Some(binding) = &mut buffer.lsp else {
            return;
        };
        match command {
            "hover" => buffer
                .input
                .update(cx, |state, cx| state.show_hover(window, cx)),
            "definition" => {
                buffer.input.focus_handle(cx).focus(window, cx);
                window.dispatch_action(Box::new(GoToDefinition), cx);
            }
            "issues" => {
                binding.show_issues = !binding.show_issues;
                cx.notify();
            }
            "next-issue" | "previous-issue" => {
                let current = buffer.input.read(cx).cursor_position();
                let entries = &binding.diagnostics;
                let next = if command == "next-issue" {
                    entries
                        .iter()
                        .find(|d| d.range.start > current)
                        .or_else(|| entries.first())
                } else {
                    entries
                        .iter()
                        .rev()
                        .find(|d| d.range.start < current)
                        .or_else(|| entries.last())
                };
                if let Some(d) = next {
                    let at = d.range.start;
                    binding.show_issues = true;
                    self.visit_issue(at, window, cx);
                }
            }
            "restart-server" => self.restart(cx),
            _ => {}
        }
    }

    fn visit_issue(&self, at: Position, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(buffer) = self.current() {
            buffer.input.update(cx, |state, cx| {
                let offset = state.text().position_to_offset(&at);
                state.set_selected_range(offset..offset, cx);
                state.focus(window, cx);
            });
        }
        cx.notify();
    }

    pub(super) fn server_status(&self, binding: &Binding, cx: &Context<Self>) -> AnyElement {
        let name = binding.server.project.server();
        let issues = &binding.diagnostics;
        let errors = issues
            .iter()
            .filter(|d| d.severity == Some(DiagnosticSeverity::ERROR))
            .count();
        let theme = cx.theme();
        let (label, hint, command) = match &*binding.server.status.borrow() {
            Status::Failed(error) => (
                format!("{name} offline"),
                format!("{error}\nClick to restart."),
                "restart-server",
            ),
            Status::Starting => (format!("{name}…"), "Starting language server".into(), ""),
            Status::Ready => {
                let label = if issues.is_empty() {
                    name.into()
                } else {
                    format!(
                        "{name}  ·  {} {}",
                        issues.len(),
                        if issues.len() == 1 { "issue" } else { "issues" }
                    )
                };
                (
                    label,
                    "Show diagnostics  ·  Next issue  F8".into(),
                    "issues",
                )
            }
        };
        div()
            .id("language-server")
            .test_support()
            .role(Role::Button)
            .aria_label(label.clone())
            .cursor_pointer()
            .rounded_sm()
            .px_1()
            .hover(|style| style.bg(theme.accent))
            .when(errors > 0, |d| d.text_color(theme.danger))
            .child(label)
            .tooltip(move |window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(hint.clone()).build(window, cx)
            })
            .on_click(cx.listener(move |v, _, w, cx| v.language_action(command, w, cx)))
            .into_any_element()
    }

    pub(super) fn issue_list(&self, binding: &Binding, cx: &Context<Self>) -> Option<AnyElement> {
        if !binding.show_issues || !binding.has_diagnostics() {
            return None;
        }
        let theme = cx.theme();
        let focus = self.current()?.input.read(cx).cursor_position();
        let count = binding.diagnostics.len();
        let selected = binding
            .diagnostics
            .iter()
            .position(|d| d.range.start == focus);
        let handle = &binding.issues_scroll;
        if let Some(index) = selected {
            handle.scroll_to_item(index, ScrollStrategy::Nearest);
        }
        Some(
            uniform_list(
                "issues",
                count,
                cx.processor(|view, range: std::ops::Range<usize>, _, cx| {
                    let theme = cx.theme();
                    let Some(buffer) = view.current() else {
                        return vec![];
                    };
                    let Some(binding) = &buffer.lsp else {
                        return vec![];
                    };
                    let focus = buffer.input.read(cx).cursor_position();
                    range
                        .filter_map(|index| {
                            let issue = binding.diagnostics.get(index)?;
                            let position = issue.range.start;
                            let message = issue.message.lines().next().unwrap_or("").to_string();
                            let full = issue.message.clone();
                            let color = match issue.severity {
                                Some(DiagnosticSeverity::ERROR) => theme.danger,
                                Some(DiagnosticSeverity::WARNING) => theme.warning,
                                _ => theme.muted_foreground,
                            };
                            Some(
                                div()
                                    .id(("issue", index))
                                    .test_support()
                                    .role(Role::Button)
                                    .aria_label(message.clone())
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .px_2()
                                    .w_full()
                                    .h(px(26.))
                                    .text_sm()
                                    .cursor_pointer()
                                    .when(focus == position, |d| d.bg(theme.accent))
                                    .hover(|style| style.bg(theme.accent))
                                    .child(div().text_color(color).child("●"))
                                    .child(
                                        div()
                                            .w(px(52.))
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child(format!(
                                                "{}:{}",
                                                position.line + 1,
                                                position.character + 1
                                            )),
                                    )
                                    .child(div().flex_1().truncate().child(message))
                                    .tooltip(move |window, cx| {
                                        gpui_kit::component::tooltip::Tooltip::new(full.clone())
                                            .build(window, cx)
                                    })
                                    .on_click(cx.listener(move |v, _, w, cx| {
                                        v.visit_issue(position, w, cx)
                                    })),
                            )
                        })
                        .collect::<Vec<_>>()
                }),
            )
            .track_scroll(handle)
            .h(px(26. * count.min(5) as f32 + 1.))
            .flex_shrink_0()
            .bg(theme.sidebar)
            .border_t_1()
            .border_color(theme.border)
            .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Binding, Editor, Position, Project, Request, Rope, RopeExt, Service, Status, position,
        scalar,
    };
    use crate::Source;
    use gpui_kit::{AppContext, EntityInputHandler as _, Task, TestAppContext, base::Root};
    use std::{
        cell::{Cell, RefCell},
        path::Path,
        rc::Rc,
    };
    use tokio::sync::mpsc;
    use tuty_extension::Extension;

    fn mock_service(root: &Path) -> (Rc<Service>, mpsc::Receiver<Request>) {
        let (sender, inbox) = mpsc::channel(64);
        (
            Rc::new(Service {
                project: Project {
                    root: root.into(),
                    language: "go",
                },
                status: Rc::new(RefCell::new(Status::Starting)),
                sender,
                sequence: Cell::new(0),
                _updates: Task::ready(()),
            }),
            inbox,
        )
    }

    // The test executor cannot finish the background save until the window update returns.
    #[gpui_kit::test]
    fn delayed_hover_and_typing_during_save_keep_each_revision_intact(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("file.go");
        std::fs::write(&path, "original").unwrap();
        let (server, mut inbox) = mock_service(root.path());
        let mut view = None;
        let window = cx.add_window(|w, cx| {
            let editor = cx.new(|cx| Editor::new(root.path().into(), w, cx));
            editor.update(cx, |v, cx| {
                let index = v.add(Source::read(path.clone(), root.path()).unwrap(), w, cx);
                v.active = Some(index);
                let b = v.current_mut().unwrap();
                b.lsp = Binding::attach(&path, server.clone(), &b.input, cx);
            });
            view = Some(editor.clone());
            Root::new(editor, w, cx)
        });
        let editor = view.unwrap();
        cx.update_window(window.into(), |_, w, cx| {
            let input = editor.read(cx).current().unwrap().input.clone();
            input.update(cx, |s, cx| s.replace_all("saved A", w, cx));
        })
        .unwrap();
        cx.update_window(window.into(), |_, w, cx| {
            let b = editor.read(cx).current().unwrap();
            let input = b.input.clone();
            let binding = b.lsp.as_ref().unwrap();
            assert!(
                binding
                    .provider
                    .query("textDocument/hover", &Rope::from("original"), 0)
                    .is_err(),
                "a delayed mouse hover must not send old text under the current version"
            );
            editor.update(cx, |v, cx| v.save(input.entity_id(), cx).detach());
            input.update(cx, |s, cx| {
                s.replace_all("unsaved B", w, cx);
                s.replace_and_mark_text_in_range(Some(9..9), "仮", None, w, cx);
            });
        })
        .unwrap();
        cx.run_until_parked();
        assert_eq!(std::fs::read_to_string(path).unwrap(), "saved A");
        cx.update(|cx| {
            let b = editor.read(cx).current().unwrap();
            assert!(b.dirty);
            assert!(b.input.read(cx).is_composing());
            assert_eq!(b.committed.to_string(), "unsaved B");
            let reply = b
                .lsp
                .as_ref()
                .unwrap()
                .provider
                .query("textDocument/hover", &Rope::from("unsaved B"), 0)
                .unwrap();
            let mut saves = vec![];
            let mut overlay = None;
            while let Ok(request) = inbox.try_recv() {
                match request {
                    Request::Save(doc) => saves.push((doc.version, doc.text.to_string())),
                    Request::Query(doc, ..) => overlay = Some((doc.version, doc.text.to_string())),
                    _ => {}
                }
            }
            assert_eq!(saves.len(), 1);
            assert_eq!(saves[0].1, "saved A");
            let (version, text) = overlay.unwrap();
            assert!(version > saves[0].0);
            assert_eq!(text, "unsaved B");
            drop(reply);
        });
    }

    #[gpui_kit::test]
    fn restart_reopens_every_overlay_before_the_new_server_starts_reading(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = tempfile::tempdir().unwrap();
        let (old, _previous) = mock_service(root.path());
        let (server, mut startup) = mock_service(root.path());
        let mut view = None;
        let window = cx.add_window(|w, cx| {
            let editor = cx.new(|cx| Editor::new(root.path().into(), w, cx));
            editor.update(cx, |v, cx| {
                for n in 0..65 {
                    let path = root.path().join(format!("f{n}.go"));
                    std::fs::write(&path, format!("package p\nconst X{n} = {n}")).unwrap();
                    let index = v.add(Source::read(path.clone(), root.path()).unwrap(), w, cx);
                    let b = v.documents[index].buffer_mut().unwrap();
                    b.lsp = Binding::attach(&path, old.clone(), &b.input, cx);
                    if n == 64 {
                        b.input.update(cx, |s, cx| {
                            s.replace_all("package p\nconst Latest = 1", w, cx);
                            s.replace_and_mark_text_in_range(Some(0..0), "仮", None, w, cx);
                        });
                    }
                }
            });
            view = Some(editor.clone());
            Root::new(editor, w, cx)
        });
        let editor = view.unwrap();
        cx.update_window(window.into(), |_, _, cx| {
            editor.update(cx, |v, cx| v.rebind(old, server.clone(), cx));
        })
        .unwrap();
        assert!(
            !matches!(*server.status.borrow(), Status::Failed(_)),
            "restart overflowed"
        );
        let Request::Reopen(opened) = startup.try_recv().unwrap() else {
            panic!("missing reopen")
        };
        assert_eq!(opened.len(), 65);
        for (n, doc) in opened.iter().enumerate() {
            assert!(doc.uri.ends_with(&format!("/f{n}.go")));
            let expected = if n == 64 {
                "package p\nconst Latest = 1".into()
            } else {
                format!("package p\nconst X{n} = {n}")
            };
            assert_eq!(doc.text.to_string(), expected);
        }
    }

    #[test]
    fn members_share_a_workspace_and_external_links_do_not_launch_servers() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let member = root.join("member");
        std::fs::create_dir(&member).unwrap();
        std::fs::write(root.join("Cargo.toml"), "[workspace]\nmembers = ['member']").unwrap();
        std::fs::write(member.join("Cargo.toml"), "[package]\nname = 'member'").unwrap();
        std::fs::write(root.join("go.work"), "use ./member").unwrap();
        std::fs::write(member.join("go.mod"), "module member").unwrap();
        for path in [member.join("foo.rs"), member.join("foo.go")] {
            assert_eq!(Project::discover(&path, root).unwrap().root, root);
            assert_eq!(Project::discover(&path, &member).unwrap().root, member);
            assert!(Project::discover(&path, &root.join("other")).is_none());
        }
    }
    #[test]
    fn utf16_columns_round_trip_and_clamp_to_the_current_line() {
        let text = Rope::from("first\n🦀界🙂 go\nlast");
        let offset = "first\n🦀界🙂 ".len();
        assert_eq!(position(&text, offset), Position::new(1, 6));
        let at = scalar(&text, Position::new(1, 6));
        assert_eq!(at, Position::new(1, 4));
        assert_eq!(text.position_to_offset(&at), offset);
        assert_eq!(scalar(&text, Position::new(1, 500)), Position::new(1, 6));
    }
}
