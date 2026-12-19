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
    rc::Rc,
    time::Duration,
};
use tokio::sync::oneshot;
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

struct Service {
    project: Project,
    status: Rc<RefCell<Status>>,
    sender: Sender,
    sequence: Cell<i32>,
    _updates: Task<()>,
}

impl Service {
    fn start(project: Project, cx: &mut Context<Editor>) -> Rc<Self> {
        let (sender, mut receiver) = transport::start(project.clone());
        let status = Rc::new(RefCell::new(Status::Starting));
        let current = status.clone();
        let updates = cx.spawn(async move |editor, cx| {
            while let Some(event) = receiver.recv().await {
                if editor
                    .update(cx, |editor, cx| {
                        match event {
                            Update::Ready => *current.borrow_mut() = Status::Ready,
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
                                    && binding.version() == version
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
    sender: Sender,
    uri: String,
    version: Cell<i32>,
}

impl Provider {
    fn snapshot(&self, text: &Rope) -> Snapshot {
        Snapshot {
            uri: self.uri.clone(),
            version: self.version.get(),
            text: text.clone(),
        }
    }

    fn query(
        &self,
        method: &'static str,
        text: &Rope,
        offset: usize,
    ) -> Result<oneshot::Receiver<Result<serde_json::Value>>> {
        let (send, receive) = oneshot::channel();
        self.sender
            .try_send(Request::Query(
                self.snapshot(text),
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
        self.server.send(Request::Close(self.provider.uri.clone()));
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
            uri: Url::from_file_path(path).ok()?.into(),
            sender: server.sender.clone(),
            version: Cell::new(server.version()),
        });
        let editor = cx.weak_entity();
        let origin = input.entity_id();
        input.update(cx, |state, cx| {
            let lsp = state.lsp_mut();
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
                let target = params.selection.map(|s| s.start);
                // Called inside an editor-state update, including same-file navigation.
                window.defer(cx, move |window, cx| {
                    let _ = editor.update(cx, |v, cx| {
                        if v.document().is_some_and(|doc| doc.id() == origin) {
                            v.open_document(path.into(), target, window, cx);
                        }
                    });
                });
                true
            }));
            server.send(Request::Sync(provider.snapshot(state.text())));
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

    fn version(&self) -> i32 {
        self.provider.version.get()
    }

    pub fn ready(&self) -> bool {
        matches!(*self.server.status.borrow(), Status::Ready)
    }

    pub fn has_diagnostics(&self) -> bool {
        !self.diagnostics.is_empty()
    }

    pub fn change(&mut self, input: &Entity<EditorState>, cx: &mut Context<Editor>) {
        self.provider.version.set(self.server.version());
        let snapshot = self.provider.snapshot(input.read(cx).text());
        let server = self.server.clone();
        let timer = cx.background_executor().timer(Duration::from_millis(140));
        self.debounce = Some(cx.spawn(async move |_, _| {
            timer.await;
            server.send(Request::Sync(snapshot));
        }));
        if !self.diagnostics.is_empty() {
            self.publish(input, vec![], cx);
        }
    }

    pub fn save(&mut self, text: &Rope) {
        self.debounce = None;
        self.server
            .send(Request::Save(self.provider.snapshot(text)));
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
        Binding::attach(&source.path, server, input, cx)
    }

    fn restart(&mut self, cx: &mut Context<Self>) {
        let Some(binding) = self.current().and_then(|b| b.lsp.as_ref()) else {
            return;
        };
        let old = binding.server.clone();
        let server = Service::start(old.project.clone(), cx);
        for b in self.documents.iter_mut().filter_map(Document::buffer_mut) {
            if b.lsp
                .as_ref()
                .is_some_and(|binding| Rc::ptr_eq(&binding.server, &old))
            {
                b.lsp = Binding::attach(&b.source.path, server.clone(), &b.input, cx);
                if let Some(binding) = &mut b.lsp {
                    binding.publish(&b.input, vec![], cx);
                }
            }
        }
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
    use super::{Position, Project, Rope, RopeExt, position, scalar};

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
