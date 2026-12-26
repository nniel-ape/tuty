//! The native host contract. Views own their content and ask the workspace to navigate.
use gpui_kit::{assets::IconName, *};
use std::{path::PathBuf, rc::Rc};

pub mod watch;

/// Coordinates from terminal output and diffs are one-based. With no position,
/// an already open file should keep its selection.
#[derive(Clone, Debug)]
pub struct FileLocation {
    pub path: PathBuf,
    /// Optional working directory for a relative reference, before trying the project root.
    pub directory: Option<PathBuf>,
    pub position: Option<(usize, usize)>,
}

impl From<PathBuf> for FileLocation {
    fn from(path: PathBuf) -> Self {
        Self {
            path,
            directory: None,
            position: None,
        }
    }
}

pub enum Event {
    Open(FileLocation),
    OpenShell(PathBuf),
    ShowChanges(PathBuf),
    FileSaved(PathBuf),
    /// Ask the host to start a trusted executable in a new project terminal.
    OpenTerminal {
        name: &'static str,
        program: String,
        args: Vec<String>,
    },
    StatusChanged,
}

pub enum Intent {
    /// Show the live Markdown buffer, including any unsaved edits.
    PreviewMarkdown(PathBuf),
    Open(FileLocation),
    ShowChanges(PathBuf),
    FileSaved(PathBuf),
    DraftPaths(Vec<PathBuf>),
    EditorExclusions(Vec<PathBuf>),
    Command(&'static str),
}

/// Contextual commands are contributed only while this surface is focused.
pub struct Command {
    pub id: &'static str,
    pub title: &'static str,
    pub shortcut: &'static str,
}

/// A compact status supplied by an extension. The host chooses how to display it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BarStatus {
    pub text: String,
    pub detail: String,
    pub badge: Option<usize>,
    pub badge_text: Option<String>,
    pub approximate: bool,
    /// Intrinsic activity, including for items without a work surface. The
    /// host also treats the item's focused work surface as active.
    pub active: bool,
    pub relevant: bool,
    pub attention: bool,
    pub progress: Option<u8>,
}

/// Preferred host presentation for a contributed panel item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BarDisplay {
    Icon,
    Badge,
    Status,
    Text,
    Indicator,
    Custom,
}

pub type BarAction = Rc<dyn Fn(&mut Window, &mut App)>;
pub type BarWorkspace = Rc<dyn Fn(&App) -> Option<BarWorkspaceState>>;
pub type BarPopover = fn(&BarStatus, BarAction, BarWorkspace, &mut Window, &mut App) -> AnyElement;

pub struct BarWorkspaceState {
    pub root: PathBuf,
    pub drafts: Vec<PathBuf>,
}
pub type BarStatusReader = Box<dyn Fn(Option<PathBuf>, &mut App) -> Task<BarStatus>>;

/// Stable presentation metadata. The host owns placement and visibility.
pub struct BarItem {
    pub id: &'static str,
    pub label: &'static str,
    pub icon: IconName,
    pub default_display: BarDisplay,
    pub popover: Option<BarPopover>,
    pub command: Option<&'static str>,
    pub indicator: bool,
    pub custom: Option<fn(&BarStatus) -> AnyElement>,
    /// Allow background reads when the item is configured as an icon.
    pub read_status_in_icon_mode: bool,
    pub read_status: Option<fn() -> Option<BarStatusReader>>,
}

/// Lifetime of a native contribution that does not own a work surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContributionScope {
    Application,
    Window,
    Workspace,
    Tab,
}

pub trait Contribution: Sized + 'static {
    const KEY: &'static str;
    const TITLE: &'static str;
    const ICON: IconName;
    const SCOPE: ContributionScope;
    const COMMANDS: &'static [Command] = &[];
    const BAR_ITEMS: &'static [BarItem] = &[];

    /// Project and tab instances receive their project's root.
    fn new(root: Option<PathBuf>, cx: &mut Context<Self>) -> Self;

    fn status(&self, _: &str, _: &App) -> BarStatus {
        BarStatus::default()
    }

    fn available(&self, _: &str, _: &App) -> bool {
        true
    }

    fn invoke(&mut self, _: &str, _: Option<&mut Window>, _: &mut Context<Self>) {}
}

pub trait Extension: Render + Focusable + EventEmitter<Event> + Sized {
    const KEY: &'static str;
    const TITLE: &'static str;
    const ICON: IconName;
    const COMMANDS: &'static [Command];
    const BAR_ITEMS: &'static [BarItem] = &[];

    fn new(root: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self;

    fn title(&self, _: &App) -> String {
        Self::TITLE.into()
    }

    fn visible(&mut self, _: bool, _: &mut Context<Self>) {}

    fn bar_status(&self, _: &App) -> BarStatus {
        BarStatus::default()
    }

    fn draft_paths(&self) -> Vec<PathBuf> {
        vec![]
    }

    fn available(&self, command: &str, cx: &App) -> bool;

    fn handle(&mut self, intent: Intent, window: &mut Window, cx: &mut Context<Self>);

    /// The host revalidates the original close target when the task resolves.
    /// A refusal must keep the entire tab, including any running sibling.
    fn prepare_close(&mut self, _: &mut Window, _: &mut Context<Self>) -> Task<bool> {
        Task::ready(true)
    }

    fn needs_confirmation(&self, _: &App) -> bool {
        false
    }
}
