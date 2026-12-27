//! Engine-independent messages for Tuty's local, experimental protocol.
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use uuid::Uuid;

pub const VERSION: u32 = 11;
pub const MAX_REQUEST_FRAME: usize = 16 * 1024 * 1024;
// A 500 × 300 screen needs about 26 MB with JSON cell attributes.
pub const MAX_RESPONSE_FRAME: usize = 32 * 1024 * 1024;
pub const MAX_INPUT: usize = 64 * 1024;

macro_rules! identifier {
    ($name:ident) => {
        #[derive(
            Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, Hash, PartialOrd, Ord,
        )]
        pub struct $name(uuid::Uuid);
        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }
        impl $name {
            pub fn new() -> Self {
                Self(uuid::Uuid::new_v4())
            }
        }
        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                self.0.fmt(f)
            }
        }
        impl std::str::FromStr for $name {
            type Err = uuid::Error;
            fn from_str(s: &str) -> Result<Self, Self::Err> {
                s.parse().map(Self)
            }
        }
    };
}

identifier!(SessionId);
identifier!(MessageId);
mod automation;
mod workspace;
pub use automation::{
    Activity, ActivityUpdate, AgentSource, AgentState, AgentStatus, ClearReason, CommandList,
    Event, EventBatch, EventKind, EventTarget, HookInfo, HookList, HookRuntime, MailboxStatus,
    Message, MessageBatch, MessageDelivery, MessageTarget, Progress, ProgressSnapshot,
    ProgressSource, UserCommand,
};
pub use workspace::{
    AuxiliaryKey, AuxiliaryTerminal, CLOSE_GRACE, CloseTarget, Extension, Launch, LaunchInfo,
    Layout, LayoutAction, Navigate, NewTab, NewTabPlacement, Order, Pane, Placement, RecentId,
    RecentItem, RecentKind, SidebarReveal, SplitAxis, SplitMode, SurfaceId, SurfaceInfo,
    SurfaceTarget, Tab, TabControl, TabId, TabMove, Tree, UndoId, UndoableClose, Workspace,
    WorkspaceClose, WorkspaceId,
};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Size {
    pub columns: u16,
    pub rows: u16,
    pub cell_width: u16,
    pub cell_height: u16,
}
impl Default for Size {
    fn default() -> Self {
        Self {
            columns: 80,
            rows: 24,
            cell_width: 8,
            cell_height: 16,
        }
    }
}
impl Size {
    // A wide character and its spacer must fit on the same row.
    pub const MIN_COLUMNS: u16 = 2;
    pub const MAX_COLUMNS: u16 = 500;
    pub const MAX_ROWS: u16 = 300;

    pub fn is_valid(&self) -> bool {
        (Self::MIN_COLUMNS..=Self::MAX_COLUMNS).contains(&self.columns)
            && (1..=Self::MAX_ROWS).contains(&self.rows)
            && self.cell_width <= 256
            && self.cell_height <= 256
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Status {
    Running,
    Exited { code: u32 },
    Failed { message: String },
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct SessionInfo {
    pub id: SessionId,
    pub pid: u32,
    pub cwd: PathBuf,
    pub title: String,
    pub status: Status,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Create {
    pub cwd: PathBuf,
    pub program: Option<String>,
    pub args: Vec<String>,
    pub size: Size,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Cell {
    pub text: String,
    pub foreground: Rgb,
    pub background: Rgb,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub wide: bool,
    pub spacer: bool,
    pub wrapline: bool,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Cursor {
    pub column: usize,
    pub row: usize,
    pub visible: bool,
    pub shape: CursorShape,
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub enum CursorShape {
    Block,
    Beam,
    Underline,
}
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Modes {
    pub alternate_screen: bool,
    pub application_cursor: bool,
    pub bracketed_paste: bool,
    pub mouse: bool,
}
/// A color the GUI may resolve against its theme. An absent source uses the cell RGB.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaletteColor {
    Foreground,
    Background,
    Ansi(u8),
    DimAnsi(u8),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ColorSources {
    pub foreground: Option<PaletteColor>,
    pub background: Option<PaletteColor>,
    pub dim_foreground: bool,
}

// Two ASCII characters per cell, independent of how often the palette roles change.
// Roles 1–16 encode ANSI, 17–24 encode dim ANSI, 25–26 encode defaults.
// Bit 5 records dim foreground. Zero means that the RGB value is authoritative.
const COLOR_CODES: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

impl ColorSources {
    pub fn append(self, target: &mut String) {
        fn code(role: Option<PaletteColor>) -> usize {
            match role {
                Some(PaletteColor::Ansi(index @ 0..=15)) => usize::from(index) + 1,
                Some(PaletteColor::DimAnsi(index @ 0..=7)) => usize::from(index) + 17,
                Some(PaletteColor::Foreground) => 25,
                Some(PaletteColor::Background) => 26,
                _ => 0,
            }
        }
        let dim = if self.dim_foreground { 32 } else { 0 };
        target.push(char::from(COLOR_CODES[code(self.foreground) | dim]));
        target.push(char::from(COLOR_CODES[code(self.background)]));
    }

    pub fn decode(source: &str) -> impl Iterator<Item = Self> {
        fn code(byte: u8) -> u8 {
            match byte {
                b'A'..=b'Z' => byte - b'A',
                b'a'..=b'z' => byte - b'a' + 26,
                b'0'..=b'9' => byte - b'0' + 52,
                b'-' => 62,
                b'_' => 63,
                _ => 0,
            }
        }
        fn role(code: u8) -> Option<PaletteColor> {
            match code {
                1..=16 => Some(PaletteColor::Ansi(code - 1)),
                17..=24 => Some(PaletteColor::DimAnsi(code - 17)),
                25 => Some(PaletteColor::Foreground),
                26 => Some(PaletteColor::Background),
                _ => None,
            }
        }
        let (pairs, _) = source.as_bytes().as_chunks::<2>();
        pairs.iter().map(|&[foreground, background]| {
            let foreground = code(foreground);
            Self {
                foreground: role(foreground & 31),
                background: role(code(background)),
                dim_foreground: foreground & 32 != 0,
            }
        })
    }
}

/// Default colors reported to terminal applications while a view controls the session.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct TerminalPalette {
    pub foreground: Rgb,
    pub background: Rgb,
    pub cursor: Rgb,
    pub ansi: [Rgb; 16],
}

/// An OSC 8 target for a contiguous half-open range of visible cells.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Hyperlink {
    pub start: usize,
    pub end: usize,
    pub uri: String,
}

/// The shell directory at output time for a run of viewport cells.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct OutputDirectory {
    pub start: usize,
    pub directory: PathBuf,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Screen {
    pub revision: u64,
    pub size: Size,
    pub cells: Vec<Cell>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<Hyperlink>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub directories: Vec<OutputDirectory>,
    pub color_sources: String,
    pub cursor: Cursor,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor_color: Option<Rgb>,
    pub modes: Modes,
    pub history_lines: usize,
    pub scroll_offset: usize,
    pub title: String,
    pub status: Status,
}

/// A bounded viewport sample for a passive thumbnail. Geometry belongs to the PTY.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Preview {
    pub revision: u64,
    pub columns: u16,
    pub lines: Vec<Vec<PreviewCell>>,
    #[serde(default)]
    pub color_sources: String,
    #[serde(default)]
    pub alternate_screen: bool,
    #[serde(default)]
    pub cursor_row: usize,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PreviewCell {
    pub text: String,
    pub foreground: Rgb,
    pub background: Rgb,
    pub width: u8,
}

impl Preview {
    pub const MAX_COLUMNS: u16 = 160;
    pub const MAX_ROWS: usize = 60;

    pub fn from_screen(screen: Screen) -> Self {
        let columns = screen.size.columns.min(Self::MAX_COLUMNS);
        let width = usize::from(screen.size.columns).max(1);
        let alternate_screen = screen.modes.alternate_screen;
        let left = if alternate_screen {
            0
        } else {
            screen
                .cursor
                .column
                .saturating_sub(usize::from(columns).saturating_sub(1))
        };
        let top = if alternate_screen {
            0
        } else {
            screen.cursor.row.saturating_sub(Self::MAX_ROWS - 1)
        };
        let mut sources = ColorSources::decode(&screen.color_sources)
            .chain(std::iter::repeat(ColorSources::default()))
            .skip(top * width);
        let mut color_sources = String::new();
        let lines = screen
            .cells
            .chunks(width)
            .skip(top)
            .take(Self::MAX_ROWS)
            .map(|row| {
                let row_sources = sources.by_ref().take(row.len());
                let cells = row
                    .iter()
                    .zip(row_sources)
                    .skip(left)
                    .take(usize::from(columns))
                    .filter(|(cell, _)| !cell.spacer)
                    .map(|(cell, source)| {
                        source.append(&mut color_sources);
                        PreviewCell {
                            text: cell.text.chars().take(12).collect(),
                            foreground: cell.foreground,
                            background: cell.background,
                            width: if cell.wide { 2 } else { 1 },
                        }
                    })
                    .collect();
                for _ in left.saturating_add(usize::from(columns)).min(row.len())..row.len() {
                    sources.next();
                }
                cells
            })
            .collect();
        Self {
            revision: screen.revision,
            columns,
            lines,
            color_sources,
            alternate_screen,
            cursor_row: screen.cursor.row - top,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Key {
    pub name: String,
    pub control: bool,
    pub alt: bool,
    pub shift: bool,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub enum Input {
    Text(String),
    Key(Key),
    Paste(String),
    /// A local paste candidate. A TUI may have enabled mouse reporting
    /// since the client received its last screen.
    RightClickPaste {
        text: String,
        column: usize,
        row: usize,
        alt: bool,
        control: bool,
    },
    Focus(bool),
    Mouse {
        column: usize,
        row: usize,
        button: u8,
        release: bool,
        shift: bool,
        alt: bool,
        control: bool,
    },
}
impl Input {
    pub fn byte_len(&self) -> usize {
        match self {
            Self::Text(s) | Self::Paste(s) | Self::RightClickPaste { text: s, .. } => s.len(),
            Self::Key(k) => k.name.len(),
            _ => 1,
        }
    }
}

/// Each connection owns at most one attachment. It is released on EOF.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "operation", content = "arguments", rename_all = "snake_case")]
pub enum Request {
    CurrentSession {
        thread: Option<Uuid>,
        session: Option<SessionId>,
    },
    Hello {
        version: u32,
    },
    Create(Create),
    List,
    Attach {
        id: SessionId,
    },
    Detach,
    Input {
        id: SessionId,
        input: Input,
    },
    Resize {
        id: SessionId,
        size: Size,
    },
    SetTerminalPalette {
        id: SessionId,
        palette: TerminalPalette,
    },
    Screen {
        id: SessionId,
        revision: Option<u64>,
        scroll_offset: usize,
    },
    Preview {
        id: SessionId,
        revision: Option<u64>,
    },
    Copy {
        id: SessionId,
        revision: u64,
        scroll_offset: usize,
        start: usize,
        end: usize,
    },
    Tree {
        revision: Option<u64>,
        #[serde(default)]
        activity_revision: Option<u64>,
    },
    Layout(LayoutAction),
    CloseWorkspace {
        target: WorkspaceClose,
        confirmed: bool,
    },
    CloseRestorableTab {
        target: CloseTarget,
        confirmed: bool,
    },
    CloseTerminals {
        target: CloseTarget,
        confirmed: bool,
    },
    /// GUI close after checking native views. Preserve the exact selection across confirmation.
    CloseSelectedTabs {
        targets: Vec<CloseTarget>,
        confirmed: bool,
    },
    CloseTabs {
        sessions: Vec<Option<SessionId>>,
        confirmed: bool,
        #[serde(default)]
        undoable: bool,
    },
    UndoClose {
        id: UndoId,
    },
    ListRecent,
    OpenRecent {
        target: Option<String>,
    },
    ClearRecent,
    SetSplit {
        session: Option<SessionId>,
        mode: SplitMode,
        axis: Option<SplitAxis>,
    },
    CloseSplit {
        target: CloseTarget,
        confirmed: bool,
    },
    Launch(Launch),
    LaunchPeer {
        session: SessionId,
        cwd: PathBuf,
        program: String,
        args: Vec<String>,
    },
    LaunchTab(NewTab),
    /// Create a selected shell tab and reveal it in the workspace tree on success.
    NewTerminalTab {
        workspace: WorkspaceId,
    },
    DuplicateTab {
        session: Option<SessionId>,
    },
    OpenAuxiliary {
        key: AuxiliaryKey,
        cwd: Option<PathBuf>,
    },
    EnsureMainTab {
        workspace: WorkspaceId,
    },
    Restore {
        surface: SurfaceId,
    },
    SessionDirectory {
        id: SessionId,
    },
    PasteText {
        id: SessionId,
        text: String,
    },
    SessionText {
        id: SessionId,
        scroll_offset: usize,
    },
    SessionBuffer {
        id: SessionId,
        lines: Option<std::num::NonZeroUsize>,
    },
    SurfaceCursor {
        target: SurfaceTarget,
    },
    SessionInput {
        id: SessionId,
        input: Input,
    },
    Activity {
        id: SessionId,
        update: ActivityUpdate,
    },
    SendMessage {
        from: Option<SessionId>,
        target: MessageTarget,
        body: String,
    },
    ReadMessages {
        id: SessionId,
        #[serde(default)]
        acknowledge: bool,
        /// Peek at the entire bounded queue. Mutually exclusive with acknowledge.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        all: bool,
    },
    MailboxStatus {
        id: SessionId,
    },
    ClaimMailbox {
        id: SessionId,
    },
    AcknowledgeMessages {
        id: SessionId,
        messages: Vec<MessageId>,
    },
    ObserveSession {
        id: SessionId,
    },
    Events {
        after: Option<u64>,
    },
    Commands {
        revision: Option<u64>,
    },
    RunCommand {
        workspace: WorkspaceId,
        id: String,
    },
    ReloadConfig,
    ListHooks,
    ReloadHooks,
    OpenWindow {
        session: Option<SessionId>,
    },
    Terminate {
        id: SessionId,
    },
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "result", content = "value", rename_all = "snake_case")]
pub enum Response {
    CurrentSession {
        session_id: SessionId,
        workspace_id: Option<WorkspaceId>,
        surface_id: Option<SurfaceId>,
        tab_id: Option<TabId>,
    },
    Hello {
        version: u32,
        server: Uuid,
    },
    Created(SessionInfo),
    Layout(Layout),
    ConfirmWorkspaceClose {
        target: WorkspaceClose,
        busy: Vec<SessionId>,
    },
    ConfirmSelectedTabs {
        targets: Vec<CloseTarget>,
        busy: Vec<SessionId>,
    },
    ConfirmClose {
        target: CloseTarget,
        busy: Vec<SessionId>,
    },
    ClosedTabs {
        tabs: Vec<TabId>,
        closed: Vec<SessionId>,
        pending: Vec<SessionId>,
    },
    DeferredClose {
        id: UndoId,
        tabs: Vec<TabId>,
        sessions: Vec<SessionId>,
    },
    Recent(Vec<RecentItem>),
    RecentOpened {
        item: RecentItem,
        layout: Box<Layout>,
        failures: Vec<(SurfaceId, String)>,
    },
    Workspace(WorkspaceId),
    Launched(LaunchInfo),
    EventBatch(EventBatch),
    SessionObservation {
        cursor: u64,
        process: Status,
        activity: Option<String>,
    },
    MessageDelivery(MessageDelivery),
    MailboxStatus(MailboxStatus),
    Messages(MessageBatch),
    AcknowledgedMessages(Vec<MessageId>),
    Commands(CommandList),
    Hooks(HookList),
    Sessions(Vec<SessionInfo>),
    Screen(Screen),
    Preview(Preview),
    Text(String),
    SurfaceCursor {
        id: SurfaceId,
        column: usize,
    },
    Directory(PathBuf),
    Unchanged,
    Ok,
    Error {
        code: ErrorCode,
        message: String,
    },
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    InvalidRequest,
    IncompatibleVersion,
    GuiUnavailable,
    UnknownSession,
    SessionUnavailable,
    Busy,
    NotAttached,
    Exited,
    QueueFull,
    StaleScreen,
    OutputTooLarge,
    Internal,
}
impl Response {
    pub fn error(code: ErrorCode, message: impl Into<String>) -> Self {
        Self::Error {
            code,
            message: message.into(),
        }
    }
}
