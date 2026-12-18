use crate::{SessionId, Status, SurfaceId, WorkspaceId};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Activity {
    pub status: Option<String>,
    pub progress: Option<u8>,
    pub notification: Option<String>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ActivityUpdate {
    Status { text: Option<String> },
    Progress { percent: Option<u8> },
    Notification { text: Option<String> },
}
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
pub struct EventTarget {
    pub session: Option<SessionId>,
    pub workspace: Option<WorkspaceId>,
    pub surface: Option<SurfaceId>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Event {
    pub sequence: u64,
    #[serde(flatten)]
    pub target: EventTarget,
    #[serde(flatten)]
    pub kind: EventKind,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EventKind {
    Started { pid: u32 },
    Exited { status: Status },
    Layout { revision: u64 },
    Activity { update: ActivityUpdate },
    HookFailed { hook: String, message: String },
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct EventBatch {
    pub cursor: u64,
    pub missed: bool,
    pub events: Vec<Event>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct UserCommand {
    pub id: String,
    pub title: String,
    pub shortcut: Option<String>,
}
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct CommandList {
    pub revision: u64,
    pub commands: Vec<UserCommand>,
    pub palette_shortcut: Option<String>,
    pub error: Option<String>,
}
