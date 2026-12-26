//! Native editor. Each open document owns its GPUI editing state for its whole lifetime.
mod external;
mod file_actions;
mod files;
mod link;
mod lsp;
mod navigation;
mod search;
mod status;
mod tabs;
pub use link::{FileLink, Link};
pub use lsp::shutdown_language_servers;
mod preview;
mod project;
use preview::Preview;

use anyhow::Context as _;
use files::{LineHistory, Replay, Source, language};
use gpui_kit::{
    assets::IconName,
    component::{
        ActiveTheme, Sizable,
        button::{Button, ButtonVariants},
        input::{
            Editor as CodeEditor, EditorState, InputEditsEvent, Position, Redo, Rope, RopeExt, Undo,
        },
        text::TextViewState,
    },
    prelude::FluentBuilder,
    *,
};
use navigation::{Location, Navigation, Visit};
use project::Project;
use std::path::{Path, PathBuf};
use tuty_extension::{Command, Event, Extension, FileLocation, Intent};

/// Resolve host command labels at render time so open editors follow shortcut changes.
pub struct SearchLabels {
    pub find_file: fn(&App) -> String,
    pub search_project: fn(&App) -> String,
}

impl Global for SearchLabels {}

impl SearchLabels {
    fn find_file(cx: &App) -> String {
        cx.try_global::<Self>()
            .map_or_else(|| "Find file".into(), |labels| (labels.find_file)(cx))
    }

    fn search_project(cx: &App) -> String {
        cx.try_global::<Self>().map_or_else(
            || "Search project".into(),
            |labels| (labels.search_project)(cx),
        )
    }
}

fn name(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

fn file_icon(path: &Path) -> IconName {
    if preview::supported(path) {
        return if preview::is_pdf(path) {
            IconName::FileText
        } else {
            IconName::Image
        };
    }
    match language(path) {
        "markdown" => IconName::FileText,
        "plaintext" => IconName::File,
        _ => IconName::FileCode,
    }
}

struct Buffer {
    source: Source,
    input: Entity<EditorState>,
    lsp: Option<lsp::Binding>,
    saved: Rope,
    /// Last committed input event. Excludes an IME's provisional marked text.
    committed: Rope,
    endings: files::Endings,
    line_history: LineHistory,
    markdown: Option<Entity<TextViewState>>,
    dirty: bool,
    saving: bool,
    saving_destination: Option<PathBuf>,
    disk_issue: Option<external::DiskIssue>,
    _changes: Subscription,
    _cursor: Subscription,
}

impl Buffer {
    fn modified(&self) -> bool {
        self.committed != self.saved || self.endings != self.source.endings
    }

    fn can_reload(&self, cx: &App) -> bool {
        let state = self.input.read(cx);
        !self.dirty && !self.saving && !state.is_composing() && state.text() == &self.saved
    }

    fn reload(&mut self, source: Source, window: &mut Window, cx: &mut Context<Editor>) {
        let text = source.text();
        self.input.update(cx, |state, cx| {
            let old = state.text().clone();
            let selections = state.selections();
            state.set_value(text.clone(), window, cx);
            let new = state.text();
            let restore = |offset| {
                let mut position = old.offset_to_position(offset);
                position.line = position.line.min(new.lines_len().saturating_sub(1) as u32);
                new.position_to_offset(&position)
            };
            let selections = selections
                .into_iter()
                .map(|(range, reversed)| (restore(range.start)..restore(range.end), reversed))
                .collect();
            state.set_selections(selections, cx);
        });
        if let Some(preview) = &self.markdown {
            preview.update(cx, |state, cx| state.set_text(&text, cx));
        }
        self.saved = self.input.read(cx).text().clone();
        self.committed = self.saved.clone();
        self.line_history = LineHistory::default();
        self.endings = source.endings.clone();
        self.source = source;
        self.dirty = false;
        self.disk_issue = None;
        if let Some(binding) = &mut self.lsp {
            binding.change(&self.input, &self.committed, false, cx);
        }
    }

    fn finish_cancellation(&self, window: &mut Window, cx: &mut App) {
        // GPUI Kit 1.0 clears the marked range when preedit becomes empty,
        // but may still hold an unreported deletion of the original selection.
        // Ask the input to flush its pending change through InputEditsEvent.
        // A cancelled preedit can only shorten the document or leave it intact.
        let state = self.input.read(cx);
        if !state.is_composing() && state.text().len() < self.committed.len() {
            self.input
                .update(cx, |state, cx| state.unmark_text(window, cx));
        }
    }
}

enum Document {
    Text(Box<Buffer>),
    Media(PathBuf, Entity<Preview>),
}
impl Document {
    fn path(&self) -> &Path {
        match self {
            Self::Text(b) => &b.source.path,
            Self::Media(path, _) => path,
        }
    }
    fn id(&self) -> EntityId {
        match self {
            Self::Text(b) => b.input.entity_id(),
            Self::Media(_, view) => view.entity_id(),
        }
    }
    fn buffer(&self) -> Option<&Buffer> {
        match self {
            Self::Text(b) => Some(b),
            Self::Media(..) => None,
        }
    }
    fn buffer_mut(&mut self) -> Option<&mut Buffer> {
        match self {
            Self::Text(b) => Some(b),
            Self::Media(..) => None,
        }
    }
}

enum Target {
    Point(usize, usize),
    Utf16(Position),
    Stored(Position),
}

struct Opening {
    name: String,
    _task: Task<()>,
}

pub struct Editor {
    root: PathBuf,
    focus: FocusHandle,
    tree_focus: FocusHandle,
    project: Project,
    compact: bool,
    documents: Vec<Document>,
    active: Option<usize>,
    tabs: ScrollHandle,
    tab_state: tabs::Tabs,
    navigation: Navigation,
    loading: Option<Opening>,
    shown: bool,
    check_disk: bool,
    file_operation: bool,
    error: Option<String>,
}

impl EventEmitter<Event> for Editor {}

impl Focusable for Editor {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        if self.document_switcher_open() {
            return self.focus.clone();
        }
        self.picker_focus(cx)
            .or_else(|| match self.document()? {
                Document::Text(b) => Some(b.markdown.as_ref().map_or_else(
                    || b.input.focus_handle(cx),
                    |preview| preview.read(cx).focus_handle().clone(),
                )),
                Document::Media(_, view) => Some(view.focus_handle(cx)),
            })
            .unwrap_or_else(|| self.focus.clone())
    }
}

impl Extension for Editor {
    const KEY: &'static str = "editor";
    const TITLE: &'static str = "Editor";
    const ICON: IconName = IconName::FileCode;
    const BAR_ITEMS: &'static [tuty_extension::BarItem] = &[tuty_extension::BarItem {
        id: "editor",
        label: "Editor",
        icon: IconName::FileCode,
        default_display: tuty_extension::BarDisplay::Icon,
        popover: None,
        command: None,
        indicator: false,
        custom: None,
        read_status_in_icon_mode: false,
        read_status: None,
    }];
    const COMMANDS: &'static [Command] = &[
        Command {
            id: "definition",
            title: "Go to definition",
            shortcut: "f12",
        },
        Command {
            id: "hover",
            title: "Show symbol information",
            shortcut: "cmd-k",
        },
        Command {
            id: "issues",
            title: "Toggle diagnostics",
            shortcut: "cmd-shift-m",
        },
        Command {
            id: "next-issue",
            title: "Next diagnostic",
            shortcut: "f8",
        },
        Command {
            id: "previous-issue",
            title: "Previous diagnostic",
            shortcut: "shift-f8",
        },
        Command {
            id: "restart-server",
            title: "Restart language server",
            shortcut: "cmd-alt-shift-l",
        },
        Command {
            id: "preview",
            title: "Toggle Markdown preview",
            shortcut: "cmd-shift-m",
        },
        Command {
            id: "save",
            title: "Save file",
            shortcut: "cmd-s",
        },
        Command {
            id: "close",
            title: "Close file",
            shortcut: "cmd-w",
        },
        Command {
            id: "go-to-line",
            title: "Go to Line and Column",
            shortcut: "ctrl-g",
        },
        Command {
            id: "go-back",
            title: "Editor: Go Back",
            shortcut: "cmd-alt-[",
        },
        Command {
            id: "go-forward",
            title: "Editor: Go Forward",
            shortcut: "cmd-alt-]",
        },
        Command {
            id: "switch-document",
            title: "Switch Recent Document",
            shortcut: "ctrl-alt-tab",
        },
        Command {
            id: "reopen-tab",
            title: "Reopen Closed Tab",
            shortcut: "cmd-shift-t",
        },
        Command {
            id: "save-all",
            title: "Save All Files",
            shortcut: "cmd-alt-s",
        },
        Command {
            id: "tree",
            title: "Toggle project files",
            shortcut: "cmd-b",
        },
        Command {
            id: "reveal-file",
            title: "Reveal Active File",
            shortcut: "cmd-alt-r",
        },
        Command {
            id: "show-changes",
            title: "Show Changes",
            shortcut: "cmd-alt-shift-d",
        },
    ];

    fn new(root: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut editor = Self {
            root,
            focus: cx.focus_handle(),
            tree_focus: cx.focus_handle(),
            project: Project::default(),
            compact: false,
            documents: vec![],
            active: None,
            tabs: ScrollHandle::new(),
            tab_state: tabs::Tabs::default(),
            navigation: Navigation::default(),
            loading: None,
            shown: true,
            check_disk: true,
            file_operation: false,
            error: None,
        };
        editor.refresh_tree(cx);
        editor.observe_disk(window, cx);
        editor
    }

    fn title(&self, _: &App) -> String {
        if self
            .documents
            .iter()
            .filter_map(Document::buffer)
            .any(|b| b.dirty)
        {
            format!("● {}", Self::TITLE)
        } else {
            Self::TITLE.into()
        }
    }

    fn visible(&mut self, shown: bool, cx: &mut Context<Self>) {
        self.shown = shown;
        if shown {
            self.check_disk = true;
            self.refresh_tree(cx);
        } else {
            self.dismiss_document_switcher();
        }
    }

    fn bar_status(&self, cx: &App) -> tuty_extension::BarStatus {
        let dirty = self.needs_confirmation(cx);
        tuty_extension::BarStatus {
            text: "Editor".into(),
            detail: if dirty {
                "Unsaved changes"
            } else {
                "No unsaved changes"
            }
            .into(),
            relevant: true,
            attention: dirty,
            ..Default::default()
        }
    }

    fn draft_paths(&self) -> Vec<PathBuf> {
        self.documents
            .iter()
            .filter_map(Document::buffer)
            .filter(|buffer| buffer.dirty)
            .map(|buffer| buffer.source.path.clone())
            .collect()
    }

    fn available(&self, command: &str, cx: &App) -> bool {
        match command {
            "save" => self.current().is_some_and(|b| {
                !b.saving
                    && !b.input.read(cx).is_composing()
                    && (b.dirty || b.input.read(cx).text() != &b.saved)
            }),
            "close" => self.document().is_some(),
            "go-to-line" => self.current().is_some(),
            "go-back" => self.navigation.available(Visit::Back),
            "go-forward" => self.navigation.available(Visit::Forward),
            "switch-document" | "reopen-tab" | "save-all" => self.tab_available(command, cx),
            "preview" => self
                .current_path()
                .is_some_and(|p| language(p) == "markdown"),
            "tree" | "files" | "search" => true,
            "reveal-file" | "show-changes" => self
                .current_path()
                .is_some_and(|path| path.starts_with(&self.root)),
            "definition" | "hover" => self
                .current()
                .and_then(|b| b.lsp.as_ref())
                .is_some_and(lsp::Binding::ready),
            "issues" | "next-issue" | "previous-issue" => self
                .current()
                .and_then(|b| b.lsp.as_ref())
                .is_some_and(lsp::Binding::has_diagnostics),
            "restart-server" => self.current().is_some_and(|b| b.lsp.is_some()),
            _ => false,
        }
    }

    fn handle(&mut self, intent: Intent, window: &mut Window, cx: &mut Context<Self>) {
        match intent {
            Intent::Open(location) => self.open(location, window, cx),
            Intent::PreviewMarkdown(path) => {
                self.open_at(path.into(), None, Visit::Preview, window, cx)
            }
            Intent::Command("files") => self.show_picker(false, window, cx),
            Intent::Command("search") => self.show_picker(true, window, cx),
            Intent::Command("tree") => {
                self.project.show_tree = Some(!self.show_tree());
                cx.notify();
            }
            Intent::Command("reveal-file") => {
                if let Some(path) = self.current_path().map(Path::to_path_buf) {
                    self.project.show_tree = Some(true);
                    self.reveal_file(&path, cx);
                }
            }
            Intent::Command("show-changes") => {
                if let Some(path) = self.current_path().map(Path::to_path_buf) {
                    self.focus_handle(cx).focus(window, cx);
                    cx.emit(Event::ShowChanges(path));
                }
            }
            Intent::Command("save") => {
                if let Some(buffer) = self.current() {
                    // InputEditsEvent can still be queued when a shortcut follows
                    // an edit in the same dispatch. Snapshot both after that event.
                    buffer.finish_cancellation(window, cx);
                    let id = buffer.input.entity_id();
                    cx.defer_in(window, move |editor, _, cx| editor.save(id, cx).detach());
                }
            }
            Intent::Command("go-to-line") => self.go_to_line(window, cx),
            Intent::Command("go-back") => self.visit_history(Visit::Back, window, cx),
            Intent::Command("go-forward") => self.visit_history(Visit::Forward, window, cx),
            Intent::Command("switch-document") => self.switch_documents(window, cx),
            Intent::Command("reopen-tab") => self.reopen_tab(window, cx),
            Intent::Command("save-all") => self.save_all(window, cx),
            Intent::Command("preview") => self.toggle_markdown(window, cx),
            Intent::Command("close") => {
                if let Some(document) = self.document() {
                    self.close_file(document.id(), window, cx);
                }
            }
            Intent::Command(name) => self.language_action(name, window, cx),
            Intent::EditorExclusions(paths) => {
                let excluded: Vec<_> = paths.into_iter().map(|path| self.root.join(path)).collect();
                if self.project.excluded != excluded {
                    self.project.excluded = excluded;
                    self.refresh_tree(cx);
                    self.search(cx);
                }
            }
            Intent::ShowChanges(_) | Intent::FileSaved(_) | Intent::DraftPaths(_) => {}
        }
    }

    fn needs_confirmation(&self, _: &App) -> bool {
        self.documents
            .iter()
            .filter_map(Document::buffer)
            .any(|b| b.dirty || b.saving)
    }

    fn prepare_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Task<bool> {
        if self.file_operation {
            return Task::ready(false);
        }
        self.confirm(None, window, cx)
    }
}

impl Editor {
    fn show_tree(&self) -> bool {
        self.project
            .show_tree
            .unwrap_or(!self.compact || self.active.is_none())
    }

    fn document(&self) -> Option<&Document> {
        self.documents.get(self.active?)
    }
    fn current(&self) -> Option<&Buffer> {
        self.document()?.buffer()
    }
    fn current_mut(&mut self) -> Option<&mut Buffer> {
        self.documents.get_mut(self.active?)?.buffer_mut()
    }
    fn current_path(&self) -> Option<&Path> {
        self.document().map(Document::path)
    }

    fn changed(&self, cx: &mut Context<Self>) {
        cx.emit(Event::StatusChanged);
        cx.notify();
    }

    fn open(&mut self, location: FileLocation, window: &mut Window, cx: &mut Context<Self>) {
        self.open_document(location, None, window, cx);
    }

    fn open_document(
        &mut self,
        location: FileLocation,
        definition: Option<Position>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = definition.map(Target::Utf16).or_else(|| {
            location
                .position
                .map(|(line, column)| Target::Point(line, column))
        });
        self.open_at(location, target, Visit::Open, window, cx);
    }

    fn open_at(
        &mut self,
        location: FileLocation,
        position: Option<Target>,
        visit: Visit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.file_operation {
            return;
        }
        let origin = self.location(cx);
        self.error = None;
        self.remember_picker();
        self.dismiss_document_switcher();
        self.loading = None;
        let FileLocation {
            path, directory, ..
        } = location;
        let mut previous = None;
        if let Some(index) = self.documents.iter().position(|doc| doc.path() == path) {
            // A Git or search result refers to disk. Language servers already
            // use the editor's live buffer, including unsaved edits.
            if matches!(position, Some(Target::Point(..)))
                && let Some(buffer) = self.documents[index].buffer().filter(|b| b.can_reload(cx))
            {
                previous = Some(buffer.source.original.clone());
            } else {
                self.finish_visit(index, position, visit, origin, window, cx);
                return;
            }
        }
        let filename = name(&path);
        let reopening = (visit == Visit::Reopen).then(|| path.clone());
        let root = self.root.clone();
        let job = cx.background_executor().spawn(async move {
            link::resolve(&path, directory.as_deref(), &root)
                .map_err(anyhow::Error::from)
                .and_then(|path| {
                    if preview::supported(&path) {
                        anyhow::ensure!(path.is_file(), "Expected a regular file");
                        Ok((path, None))
                    } else {
                        Source::read(path.clone(), &root).map(|source| (path, Some(source)))
                    }
                })
                .with_context(|| format!("Open {}", path.display()))
        });
        let task = cx.spawn_in(window, async move |view, cx| {
            let loaded = job.await;
            let _ = view.update_in(cx, |view, window, cx| {
                view.loading = None;
                match loaded {
                    Ok((path, source)) => {
                        if view
                            .documents
                            .iter()
                            .filter_map(Document::buffer)
                            .any(|buffer| buffer.saving_destination.as_ref() == Some(&path))
                        {
                            view.error = Some(
                                "This file is being saved. Open it again after the save finishes."
                                    .into(),
                            );
                            cx.notify();
                            return;
                        }
                        let mut index =
                            if let Some(i) = view.documents.iter().position(|d| d.path() == path) {
                                // Never replace edits or a newer save made during the read.
                                if let Some(source) = source
                                    && matches!(position, Some(Target::Point(..)))
                                    && let Some(buffer) = view.documents[i].buffer_mut()
                                    && buffer.can_reload(cx)
                                    && previous.as_ref().is_none_or(|old| {
                                        std::sync::Arc::ptr_eq(old, &buffer.source.original)
                                    })
                                    && source.original != buffer.source.original
                                {
                                    buffer.reload(source, window, cx);
                                }
                                i
                            } else if let Some(source) = source {
                                view.add(source, window, cx)
                            } else {
                                let preview = cx.new(|cx| Preview::new(path.clone(), cx));
                                view.documents.push(Document::Media(path, preview));
                                view.documents.len() - 1
                            };
                        if let Some(path) = reopening.as_deref()
                            && view
                                .tab_state
                                .take_closed(path)
                                .is_some_and(|tab| tab.pinned)
                        {
                            let id = view.documents[index].id();
                            view.set_tab_pin(id, true, cx);
                            index = view
                                .documents
                                .iter()
                                .position(|doc| doc.id() == id)
                                .unwrap_or(index);
                        }
                        view.finish_visit(index, position, visit, origin, window, cx);
                    }
                    Err(e) => {
                        if let Some(path) = reopening {
                            view.tab_state.take_closed(&path);
                        }
                        view.navigation.forget_failed(visit);
                        view.error = Some(format!("{e:#}"));
                    }
                }
                cx.notify();
            });
        });
        self.loading = Some(Opening {
            name: filename,
            _task: task,
        });
        cx.notify();
    }

    fn finish_visit(
        &mut self,
        index: usize,
        position: Option<Target>,
        visit: Visit,
        origin: Option<Location>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.tab_state.take_closed(self.documents[index].path());
        self.select(index, position, window, cx);
        if visit == Visit::Preview
            && self
                .current()
                .is_some_and(|b| b.markdown.is_none() && language(&b.source.path) == "markdown")
        {
            self.toggle_markdown(window, cx);
        }
        let current = self.location(cx);
        self.navigation.record(visit, origin, current);
    }

    fn add(&mut self, source: Source, window: &mut Window, cx: &mut Context<Self>) -> usize {
        let lang = language(&source.path);
        let input = cx.new(|cx| {
            EditorState::new(window, cx)
                .language(lang)
                .line_number(true)
                .soft_wrap(false)
                .default_value(source.text())
        });
        let lsp = self.attach_server(&source, &input, cx);
        let changes = cx.subscribe(&input, |view, input, event: &InputEditsEvent, cx| {
            if let Some(buffer) = view
                .documents
                .iter_mut()
                .filter_map(Document::buffer_mut)
                .find(|b| b.input == input)
            {
                let state = input.read(cx);
                for (edit, after) in event.edits() {
                    buffer.line_history.apply(
                        &mut buffer.endings,
                        &buffer.committed,
                        edit,
                        after,
                        || (state.text() == after).then(|| state.cursor()),
                    );
                    buffer.committed = after.clone();
                }
                buffer.line_history.replay = None;
                if let Some(binding) = &mut buffer.lsp {
                    binding.change(&input, &buffer.committed, buffer.saving, cx);
                }
                let dirty = buffer.modified();
                if !dirty && !buffer.saving {
                    buffer.line_history.clear_shifts();
                }
                if dirty != buffer.dirty {
                    buffer.dirty = dirty;
                    view.changed(cx);
                }
            }
        });
        let cursor = cx.observe_in(&input, window, |view, input, window, cx| {
            if let Some(buffer) = view
                .documents
                .iter()
                .filter_map(Document::buffer)
                .find(|b| b.input == input)
            {
                buffer.finish_cancellation(window, cx);
            }
            cx.notify();
        });
        self.documents.push(Document::Text(Box::new(Buffer {
            markdown: None,
            endings: source.endings.clone(),
            line_history: LineHistory::default(),
            source,
            lsp,
            saved: input.read(cx).text().clone(),
            committed: input.read(cx).text().clone(),
            input,
            dirty: false,
            saving: false,
            saving_destination: None,
            disk_issue: None,
            _changes: changes,
            _cursor: cursor,
        })));
        self.documents.len() - 1
    }

    // Queue direction in the same order as immutable edit events. If the
    // input had nothing to undo it propagates the action back to clear it.
    fn mark_replay(&self, replay: Option<Replay>, window: &Window, cx: &mut Context<Self>) {
        if let Some(buffer) = self.current() {
            let input = buffer.input.entity_id();
            cx.defer_in(window, move |view, _, _| {
                if let Some(buffer) = view
                    .documents
                    .iter_mut()
                    .filter_map(Document::buffer_mut)
                    .find(|buffer| buffer.input.entity_id() == input)
                {
                    buffer.line_history.replay = replay;
                }
            });
        }
        cx.propagate();
    }

    fn select(
        &mut self,
        index: usize,
        position: Option<Target>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if index >= self.documents.len() {
            return;
        };
        let owns_focus =
            self.focus.contains_focused(window, cx) || self.focus_handle(cx).is_focused(window);
        self.active = Some(index);
        self.tab_state
            .remember(self.documents[index].id(), self.documents[index].path());
        if let Some(target) = position
            && let Some(buffer) = self.current_mut()
        {
            buffer.markdown = None;
            buffer.input.update(cx, |state, cx| {
                let at = match target {
                    Target::Point(line, column) => Position::new(
                        buffer
                            .line_history
                            .buffer_row(
                                line.saturating_sub(1)
                                    .min(buffer.saved.lines_len().saturating_sub(1)),
                            )
                            .min(state.text().lines_len().saturating_sub(1))
                            as u32,
                        column.saturating_sub(1).min(u32::MAX as usize) as u32,
                    ),
                    Target::Utf16(position) => lsp::scalar(state.text(), position),
                    Target::Stored(position) => Position::new(
                        position
                            .line
                            .min(state.text().lines_len().saturating_sub(1) as u32),
                        position.character,
                    ),
                };
                let offset = state.text().position_to_offset(&at);
                state.set_selected_range(offset..offset, cx);
            });
        }
        if owns_focus {
            self.focus_handle(cx).focus(window, cx);
        }
        self.tabs.scroll_to_item(index);
        if let Some(path) = self.current_path().map(Path::to_path_buf) {
            self.reveal_file(&path, cx);
        }
        self.changed(cx);
    }

    fn save(&mut self, id: EntityId, cx: &mut Context<Self>) -> Task<bool> {
        self.save_to(id, None, cx)
    }

    fn save_to(
        &mut self,
        id: EntityId,
        destination: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) -> Task<bool> {
        if self.file_operation {
            return Task::ready(false);
        }
        if let Some(path) = &destination
            && self.documents.iter().any(|doc| {
                doc.path() == path
                    || doc
                        .buffer()
                        .is_some_and(|b| b.saving_destination.as_ref() == Some(path))
            })
        {
            self.error = Some(format!(
                "{} is already open or being saved.",
                path.display()
            ));
            cx.notify();
            return Task::ready(false);
        }
        let Some(buffer) = self
            .documents
            .iter_mut()
            .filter_map(Document::buffer_mut)
            .find(|b| b.input.entity_id() == id && !b.saving && !b.input.read(cx).is_composing())
        else {
            return Task::ready(false);
        };
        let snapshot = buffer.committed.clone();
        buffer.line_history.begin_save();
        let data = snapshot.clone();
        let source = buffer.source.clone();
        let endings = buffer.endings.clone();
        buffer.saving = true;
        buffer.saving_destination = destination.clone();
        self.error = None;
        cx.notify();
        let save_as = destination.is_some();
        let root = self.root.clone();
        let task = cx.background_executor().spawn(async move {
            if let Some(path) = destination {
                source.save_as(path, &root, data.to_string(), endings)
            } else {
                source.save(data.to_string(), endings)
            }
        });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            view.update(cx, |view, cx| {
                let Some(buffer) = view
                    .documents
                    .iter_mut()
                    .filter_map(Document::buffer_mut)
                    .find(|b| b.input.entity_id() == id)
                else {
                    return false;
                };
                buffer.saving = false;
                buffer.saving_destination = None;
                buffer.line_history.finish_save(result.is_ok());
                if let Some(binding) = &mut buffer.lsp {
                    binding.finish_save(
                        &buffer.input,
                        &buffer.committed,
                        result.is_ok() && !save_as,
                        cx,
                    );
                }
                let mut refresh_tree = false;
                let mut rebind = None;
                let mut saved_path = None;
                match result {
                    Ok(source) => {
                        saved_path = Some(source.path.clone());
                        refresh_tree = save_as
                            || source
                                .path
                                .file_name()
                                .is_some_and(|name| name == ".gitignore");
                        if save_as {
                            buffer.input.update(cx, |state, cx| {
                                state.set_highlighter(language(&source.path), cx)
                            });
                            buffer.markdown = None;
                            rebind = Some((source.clone(), buffer.input.clone()));
                        }
                        buffer.source = source;
                        buffer.disk_issue = None;
                        buffer.saved = snapshot;
                        buffer.dirty = buffer.modified();
                        if !buffer.dirty {
                            buffer.line_history.clear_shifts();
                        }
                    }
                    Err(error) => {
                        view.check_disk = true;
                        view.error = Some(format!(
                            "Save {} failed · {error:#}",
                            name(&buffer.source.path)
                        ));
                    }
                }
                let saved = !buffer.dirty && view.error.is_none();
                if let Some((source, input)) = rebind {
                    let binding = view.attach_server(&source, &input, cx);
                    if let Some(buffer) = view
                        .documents
                        .iter_mut()
                        .filter_map(Document::buffer_mut)
                        .find(|b| b.input == input)
                    {
                        buffer.lsp = binding;
                    }
                }
                if refresh_tree {
                    view.refresh_tree(cx);
                }
                if let Some(path) = saved_path {
                    cx.emit(Event::FileSaved(path));
                }
                view.changed(cx);
                saved
            })
            .unwrap_or(false)
        })
    }

    fn confirm(
        &mut self,
        only: Option<Vec<EntityId>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<bool> {
        let mut pending = Vec::new();
        for b in self
            .documents
            .iter()
            .filter_map(Document::buffer)
            .filter(|b| {
                only.as_ref()
                    .is_none_or(|ids| ids.contains(&b.input.entity_id()))
            })
        {
            if b.saving {
                self.error = Some("Saving in progress. Try closing again when it finishes.".into());
                cx.notify();
                return Task::ready(false);
            }
            if b.dirty {
                pending.push((b.input.entity_id(), name(&b.source.path)));
            }
        }
        if pending.is_empty() {
            return Task::ready(true);
        }
        let (question, save) = if pending.len() == 1 {
            (format!("Save changes to {}?", pending[0].1), "Save")
        } else {
            (
                format!("Save changes to {} files?", pending.len()),
                "Save All",
            )
        };
        let answer = window.prompt(
            PromptLevel::Warning,
            &question,
            Some("Discarding changes loses your unsaved edits."),
            &[
                PromptButton::ok(save),
                PromptButton::cancel("Cancel"),
                PromptButton::new("Discard"),
            ],
            cx,
        );
        cx.spawn(async move |view, cx| match answer.await {
            Ok(0) => {
                for (id, _) in pending {
                    let Ok(write) = view.update(cx, |view, cx| view.save(id, cx)) else {
                        return false;
                    };
                    if !write.await {
                        return false;
                    }
                }
                view.update(cx, |v, _| {
                    !v.documents.iter().filter_map(Document::buffer).any(|b| {
                        b.dirty
                            && only
                                .as_ref()
                                .is_none_or(|ids| ids.contains(&b.input.entity_id()))
                    })
                })
                .unwrap_or(false)
            }
            Ok(2) => true,
            _ => false,
        })
    }
}

impl Render for Editor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let current = self.current();
        let labels = self.tab_captions();
        let tabs = div()
            .h(px(32.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .bg(theme.sidebar)
            .border_b_1()
            .border_color(theme.border)
            .child(
                Button::new("toggle-files")
                    .ghost()
                    .small()
                    .icon(IconName::PanelLeft)
                    .tooltip("Toggle files  ⌘B")
                    .on_click(cx.listener(|v, _, w, cx| v.handle(Intent::Command("tree"), w, cx))),
            )
            .child(
                div()
                    .id("file-tabs")
                    .test_support()
                    .role(Role::Group)
                    .flex()
                    .flex_1()
                    .h_full()
                    .overflow_x_scroll()
                    .track_scroll(&self.tabs)
                    .children(
                        self.documents
                            .iter()
                            .enumerate()
                            .map(|(i, b)| self.file_tab(i, b, labels[i].clone(), cx)),
                    ),
            )
            .when(self.available("preview", cx), |d| {
                let shown = current.is_some_and(|b| b.markdown.is_some());
                d.child(
                    Button::new("markdown-toggle")
                        .ghost()
                        .small()
                        .icon(if shown {
                            IconName::FileCode
                        } else {
                            IconName::Eye
                        })
                        .tooltip("Toggle Markdown preview  ⇧⌘M")
                        .accessibility_label("Toggle Markdown preview")
                        .on_click(cx.listener(|v, _, w, cx| v.toggle_markdown(w, cx))),
                )
            })
            .child(
                Button::new("quick-open")
                    .ghost()
                    .small()
                    .icon(IconName::Search)
                    .tooltip(SearchLabels::find_file(cx))
                    .on_click(cx.listener(|v, _, w, cx| v.show_picker(false, w, cx))),
            );
        let body = if let Some(Document::Media(_, view)) = self.document() {
            div().size_full().child(view.clone())
        } else if let Some(buffer) = current {
            div()
                .size_full()
                .flex()
                .flex_col()
                .when(matches!(buffer.endings, files::Endings::Mixed(_)), |view| {
                    view.capture_action(cx.listener(|editor, _: &Undo, w, cx| {
                        editor.mark_replay(Some(Replay::Undo), w, cx)
                    }))
                    .capture_action(cx.listener(|editor, _: &Redo, w, cx| {
                        editor.mark_replay(Some(Replay::Redo), w, cx)
                    }))
                    .on_action(
                        cx.listener(|editor, _: &Undo, w, cx| editor.mark_replay(None, w, cx)),
                    )
                    .on_action(
                        cx.listener(|editor, _: &Redo, w, cx| editor.mark_replay(None, w, cx)),
                    )
                })
                .child(div().flex_1().min_h_0().overflow_hidden().py_1().child(
                    if let Some(source) = &buffer.markdown {
                        self.markdown(buffer, source.clone(), cx)
                    } else {
                        CodeEditor::new(&buffer.input)
                            .appearance(false)
                            .bordered(false)
                            .size_full()
                            .aria_label(name(&buffer.source.path))
                            .into_any_element()
                    },
                ))
                .when(buffer.disk_issue.is_some(), |view| {
                    view.child(self.disk_issue_bar(buffer, cx))
                })
                .children(
                    buffer
                        .lsp
                        .as_ref()
                        .and_then(|binding| self.issue_list(binding, cx)),
                )
                .child(self.status_bar(buffer, cx))
        } else {
            div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .child(
                    Button::new("empty-new-file")
                        .ghost()
                        .icon(IconName::Plus)
                        .label("New File…")
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.name_entry(
                                file_actions::EntryAction::NewFile,
                                view.root.clone(),
                                window,
                                cx,
                            );
                        })),
                )
                .child(
                    Button::new("find-file")
                        .ghost()
                        .icon(IconName::FileSearch)
                        .label(SearchLabels::find_file(cx))
                        .on_click(cx.listener(|v, _, w, cx| v.show_picker(false, w, cx))),
                )
                .child(
                    Button::new("find-text")
                        .ghost()
                        .icon(IconName::Search)
                        .label(SearchLabels::search_project(cx))
                        .on_click(cx.listener(|v, _, w, cx| v.show_picker(true, w, cx))),
                )
        };
        let host = cx.weak_entity();
        let compact = self.compact;
        let tree = self.show_tree();
        div()
            .on_children_prepainted(move |children, window, cx| {
                let count = if tree { 2 } else { 1 };
                let width = children
                    .iter()
                    .take(count)
                    .fold(px(0.), |total, b| total + b.size.width);
                let narrow = width < px(540.);
                if width > px(0.) && narrow != compact {
                    let host = host.clone();
                    window.defer(cx, move |_, cx| {
                        let _ = host.update(cx, |v, cx| {
                            v.compact = narrow;
                            cx.notify();
                        });
                    });
                }
            })
            .id("project-editor")
            .test_support()
            .role(Role::Group)
            .aria_label("Editor")
            .on_mouse_move(cx.listener(|view, event: &MouseMoveEvent, _, cx| {
                if let Some((x, width)) = view.project.tree_drag {
                    view.project.tree_width =
                        Some((width + event.position.x - x).clamp(px(140.), px(500.)));
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|view, _, _, _| view.project.tree_drag = None),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|view, _, _, _| view.project.tree_drag = None),
            )
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(Self::document_switch_key))
            .relative()
            .size_full()
            .flex()
            .bg(theme.background)
            .text_color(theme.foreground)
            .children(tree.then(|| self.tree(cx)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(tabs)
                    .children(self.loading.as_ref().map(|opening| {
                        let label = format!("Opening {}…", opening.name);
                        div()
                            .id("editor-loading")
                            .test_support()
                            .role(Role::Status)
                            .aria_label(label.clone())
                            .px_2()
                            .py_1()
                            .text_xs()
                            .truncate()
                            .text_color(theme.muted_foreground)
                            .child(label)
                    }))
                    .children(self.error.as_ref().map(|message| {
                        div()
                            .id("editor-error")
                            .test_support()
                            .role(Role::Status)
                            .aria_label(message.clone())
                            .flex()
                            .items_center()
                            .px_2()
                            .py_1()
                            .text_sm()
                            .text_color(theme.danger)
                            .gap_1()
                            .child(div().flex_1().min_w_0().child(message.clone()))
                            .child(
                                Button::new("editor-copy-error")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Copy)
                                    .tooltip("Copy error")
                                    .accessibility_label("Copy error")
                                    .on_click({
                                        let message = message.clone();
                                        move |_, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                message.clone(),
                                            ))
                                        }
                                    }),
                            )
                            .child(
                                Button::new("editor-dismiss")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::X)
                                    .on_click(cx.listener(|v, _, _, cx| {
                                        v.error = None;
                                        cx.notify();
                                    })),
                            )
                    }))
                    .child(div().flex_1().min_h_0().child(body)),
            )
            .children(
                self.document_switcher(cx)
                    .map(|element| deferred(element).with_priority(1)),
            )
            .children(self.picker(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::{Editor, Extension, Intent, Source};
    use gpui_kit::{
        AppContext as _, EntityInputHandler as _, Focusable as _, TestAppContext, base::Root,
        test::TestWindowExt,
    };

    enum Finish {
        Unmark,
        Replace,
        Clear,
        ClearAndSave,
    }

    #[gpui_kit::test]
    fn save_as_rejects_the_path_of_an_open_document_removed_from_disk(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = tempfile::tempdir().unwrap();
        let first = root.path().join("first.txt");
        let second = root.path().join("second.txt");
        std::fs::write(&first, "first").unwrap();
        std::fs::write(&second, "second").unwrap();
        let mut editor = None;
        cx.add_window(|window, cx| {
            let view = cx.new(|cx| Editor::new(root.path().into(), window, cx));
            view.update(cx, |view, cx| {
                for path in [&first, &second] {
                    view.add(Source::read(path.clone(), root.path()).unwrap(), window, cx);
                }
            });
            editor = Some(view.clone());
            Root::new(view, window, cx)
        });
        std::fs::remove_file(&second).unwrap();
        let editor = editor.unwrap();
        cx.update(|cx| {
            editor.update(cx, |view, cx| {
                let id = view.documents[0].id();
                view.save_to(id, Some(second.clone()), cx).detach();
                assert!(view.error.as_ref().unwrap().contains("already open"));
            })
        });
        cx.run_until_parked();
        assert!(!second.exists());
        cx.update(|cx| {
            let view = editor.read(cx);
            assert_eq!(view.documents[0].path(), first);
            assert_eq!(view.documents[1].path(), second);
        });
    }

    #[gpui_kit::test]
    fn terminal_preview_reuses_the_dirty_buffer_and_source_links_edit(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = tempfile::tempdir().unwrap();
        let path = root.path().canonicalize().unwrap().join("notes.markdown");
        std::fs::write(&path, "# Before").unwrap();
        let mut editor = None;
        let handle = cx.add_window(|window, cx| {
            let view = cx.new(|cx| Editor::new(root.path().into(), window, cx));
            view.update(cx, |view, cx| {
                view.handle(Intent::PreviewMarkdown(path.clone()), window, cx);
            });
            editor = Some(view.clone());
            Root::new(view, window, cx)
        });
        cx.run_until_parked();
        let editor = editor.unwrap();
        let input = cx
            .update_window(handle.into(), |_, window, cx| {
                window.render_frame(cx);
                let input = editor.update(cx, |view, cx| {
                    assert!(view.current().unwrap().markdown.is_some());
                    view.handle(Intent::Command("preview"), window, cx);
                    view.current().unwrap().input.clone()
                });
                input.update(cx, |state, cx| {
                    state.replace_text_in_range(Some(0..8), "# Unsaved", window, cx)
                });
                input
            })
            .unwrap();
        cx.update_window(handle.into(), |_, window, cx| {
            editor.update(cx, |view, cx| {
                assert!(view.current().unwrap().dirty);
                view.handle(Intent::PreviewMarkdown(path.clone()), window, cx);
                let preview = view.current().unwrap().markdown.clone().unwrap();
                assert_eq!(preview.read(cx).rendered_text().as_str(), "Unsaved\n");
                view.handle(Intent::PreviewMarkdown(path.clone()), window, cx);
                assert_eq!(view.current().unwrap().markdown.as_ref(), Some(&preview));
                let mut location = tuty_extension::FileLocation::from(path.clone());
                location.position = Some((1, 2));
                view.handle(Intent::Open(location), window, cx);
                assert!(view.current().unwrap().markdown.is_none());
                assert_eq!(view.current().unwrap().input, input);
                assert_eq!(input.read(cx).value().as_str(), "# Unsaved");
                assert_eq!(view.documents.len(), 1);
                assert!(view.current().unwrap().dirty);
            });
            window.render_frame(cx);
        })
        .unwrap();
        assert_eq!(std::fs::read_to_string(path).unwrap(), "# Before");
    }

    #[gpui_kit::test]
    fn reloading_an_open_markdown_preview_updates_its_rendered_text(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("notes.md");
        std::fs::write(&path, "# Before").unwrap();
        cx.add_window(|window, cx| {
            let view = cx.new(|cx| Editor::new(root.path().into(), window, cx));
            view.update(cx, |view, cx| {
                let index = view.add(Source::read(path.clone(), root.path()).unwrap(), window, cx);
                view.select(index, None, window, cx);
                view.toggle_markdown(window, cx);
                let buffer = view.current_mut().unwrap();
                let preview = buffer.markdown.clone().unwrap();
                std::fs::write(&path, "# After").unwrap();
                buffer.reload(buffer.source.read_current().unwrap(), window, cx);
                assert_eq!(buffer.markdown.as_ref(), Some(&preview));
                assert_eq!(preview.read(cx).rendered_text().as_str(), "After\n");
            });
            Root::new(view, window, cx)
        });
    }

    #[gpui_kit::test]
    fn composition_replacing_a_newline_preserves_its_neighbors_and_undo(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        check_composition(
            cx,
            "first\r\nsecond\nlast",
            0..6,
            "ésecond\nlast",
            Finish::Unmark,
        );
        check_composition(
            cx,
            "first\r\nsecond\nlast",
            0..6,
            "second\nlast",
            Finish::Clear,
        );
        check_composition(
            cx,
            "same\r\nsame\nlast",
            5..10,
            "same\r\nlast",
            Finish::ClearAndSave,
        );
        check_composition(
            cx,
            "🦀\nsame\r\nsame\nlast\r\n",
            3..8,
            "🦀\nésame\nlast\r\n",
            Finish::Replace,
        );
    }

    fn check_composition(
        cx: &mut TestAppContext,
        original: &str,
        range: std::ops::Range<usize>,
        changed: &str,
        finish: Finish,
    ) {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("notes.txt");
        std::fs::write(&path, original).unwrap();
        let source = Source::read(path.clone(), root.path()).unwrap();
        let mut editor = None;
        let handle = cx.add_window(|w, cx| {
            let view = cx.new(|cx| Editor::new(root.path().into(), w, cx));
            view.update(cx, |v, cx| {
                let index = v.add(source, w, cx);
                v.select(index, None, w, cx);
                v.focus_handle(cx).focus(w, cx);
            });
            editor = Some(view.clone());
            Root::new(view, w, cx)
        });
        let editor = editor.unwrap();
        cx.update_window(handle.into(), |_, w, cx| {
            w.render_frame(cx);
            let input = editor.read(cx).current().unwrap().input.clone();
            input.update(cx, |input, cx| {
                input.replace_and_mark_text_in_range(
                    Some(range),
                    if matches!(finish, Finish::Replace) {
                        "e"
                    } else {
                        "é"
                    },
                    Some(1..1),
                    w,
                    cx,
                );
                match finish {
                    Finish::Unmark => input.unmark_text(w, cx),
                    Finish::Replace => input.replace_text_in_range(None, "é", w, cx),
                    Finish::Clear | Finish::ClearAndSave => {
                        input.replace_and_mark_text_in_range(None, "", None, w, cx)
                    }
                }
            });
            if matches!(finish, Finish::ClearAndSave) {
                editor.update(cx, |v, cx| v.handle(Intent::Command("save"), w, cx));
            }
        })
        .unwrap();
        cx.run_until_parked();
        if matches!(finish, Finish::ClearAndSave) {
            assert_eq!(std::fs::read_to_string(&path).unwrap(), changed);
        } else {
            cx.update(|cx| {
                let view = editor.read(cx);
                assert!(view.available("save", cx));
                assert!(view.needs_confirmation(cx));
            });
        }
        for (key, expected) in [
            (None, changed),
            (Some("cmd-z"), original),
            (Some("cmd-shift-z"), changed),
        ] {
            cx.run_until_parked();
            cx.update_window(handle.into(), |_, w, cx| {
                w.render_frame(cx);
                if let Some(key) = key {
                    w.press(key, cx);
                }
                editor.update(cx, |v, cx| v.handle(Intent::Command("save"), w, cx));
            })
            .unwrap();
            cx.run_until_parked();
            assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
        }
    }
}
