//! Engine-independent messages for Tuty's local, experimental protocol.
use serde::{Deserialize, Serialize};
use std::{fmt, path::PathBuf, str::FromStr};
use uuid::Uuid;

pub const VERSION: u32 = 1;
pub const MAX_FRAME: usize = 16 * 1024 * 1024;
pub const MAX_INPUT: usize = 64 * 1024;

/// Stable for one process environment; never reused for a replacement shell.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SessionId(Uuid);
impl Default for SessionId {
    fn default() -> Self {
        Self::new()
    }
}
impl SessionId {
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }
}
impl fmt::Display for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}
impl FromStr for SessionId {
    type Err = uuid::Error;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        s.parse().map(Self)
    }
}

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
    pub fn is_valid(&self) -> bool {
        self.columns > 0
            && self.rows > 0
            && self.columns <= 500
            && self.rows <= 300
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
#[derive(Clone, Debug, Deserialize, Serialize)]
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
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Screen {
    pub revision: u64,
    pub size: Size,
    pub cells: Vec<Cell>,
    pub cursor: Cursor,
    pub modes: Modes,
    pub history_lines: usize,
    pub scroll_offset: usize,
    pub title: String,
    pub status: Status,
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
            Self::Text(s) | Self::Paste(s) => s.len(),
            Self::Key(k) => k.name.len(),
            _ => 1,
        }
    }
}

/// Each connection owns at most one attachment. It is released on EOF.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "operation", content = "arguments", rename_all = "snake_case")]
pub enum Request {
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
    Screen {
        id: SessionId,
        revision: Option<u64>,
        scroll_offset: usize,
    },
    Copy {
        id: SessionId,
        revision: u64,
        scroll_offset: usize,
        start: usize,
        end: usize,
    },
    Terminate {
        id: SessionId,
    },
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "result", content = "value", rename_all = "snake_case")]
pub enum Response {
    Hello { version: u32, server: Uuid },
    Created(SessionInfo),
    Sessions(Vec<SessionInfo>),
    Screen(Screen),
    Text(String),
    Unchanged,
    Ok,
    Error { code: ErrorCode, message: String },
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    InvalidRequest,
    IncompatibleVersion,
    UnknownSession,
    Busy,
    NotAttached,
    Exited,
    QueueFull,
    StaleScreen,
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
