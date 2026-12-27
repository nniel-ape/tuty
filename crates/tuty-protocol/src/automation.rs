use crate::{ErrorCode, MessageId, SessionId, Status, SurfaceId, TabId, WorkspaceId};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentState {
    #[default]
    Idle,
    Working,
    GoalActive,
    Waiting,
    Completed,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentSource {
    Osc,
    Cli,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct AgentStatus {
    pub state: AgentState,
    pub name: Option<String>,
    pub source: Option<AgentSource>,
    pub reason: Option<String>,
    pub revision: u64,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Activity {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentStatus>,
    pub status: Option<String>,
    pub progress: Option<Progress>,
    pub notification: Option<String>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ActivityUpdate {
    AgentStatus {
        agent: AgentStatus,
        #[serde(default)]
        expected: Option<AgentStatus>,
    },
    Status {
        text: Option<String>,
    },
    Progress {
        progress: Option<Progress>,
        #[serde(default)]
        source: ProgressSource,
        #[serde(default)]
        reason: Option<ClearReason>,
    },
    Notification {
        text: Option<String>,
    },
}
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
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
    #[serde(rename = "app.launched")]
    AppLaunched,
    #[serde(rename = "session.selected")]
    SessionSelected {
        tab: Option<TabId>,
    },
    #[serde(rename = "pane.focused")]
    PaneFocused {
        tab: Option<TabId>,
    },
    Started {
        pid: u32,
    },
    Exited {
        status: Status,
    },
    Layout {
        revision: u64,
    },
    Activity {
        update: ActivityUpdate,
    },
    HookFailed {
        hook: String,
        message: String,
    },
    Message {
        id: MessageId,
        from: Option<SessionId>,
    },
}
impl EventKind {
    /// The filter and hook name. Activity events retain their existing wire shape.
    pub fn topic(&self) -> &'static str {
        match self {
            Self::AppLaunched => "app.launched",
            Self::SessionSelected { .. } => "session.selected",
            Self::PaneFocused { .. } => "pane.focused",
            Self::Started { .. } => "started",
            Self::Exited { .. } => "exited",
            Self::Layout { .. } => "layout",
            Self::HookFailed { .. } => "hook_failed",
            Self::Message { .. } => "message",
            Self::Activity { update } => match update {
                ActivityUpdate::AgentStatus { .. } => "agent_status",
                ActivityUpdate::Status { .. } => "status",
                ActivityUpdate::Progress { .. } => "progress",
                ActivityUpdate::Notification { .. } => "notification",
            },
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct HookRuntime {
    pub running_sequence: Option<u64>,
    pub pending: usize,
    pub dropped: u64,
    pub completed: u64,
    pub failures: u64,
    pub last_failure: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct HookInfo {
    pub id: String,
    pub on: String,
    #[serde(flatten)]
    pub runtime: HookRuntime,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct HookList {
    pub path: Option<std::path::PathBuf>,
    pub revision: u64,
    pub error: Option<String>,
    pub dropped_events: u64,
    pub hooks: Vec<HookInfo>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct EventBatch {
    pub cursor: u64,
    pub missed: bool,
    pub events: Vec<Event>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MessageTarget {
    Sessions { ids: Vec<SessionId> },
    Workspace { id: WorkspaceId },
    All,
    Peer,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Message {
    pub id: MessageId,
    pub from: Option<SessionId>,
    pub to: SessionId,
    pub body: String,
}

/// Listener ownership and queue depth from the same registry snapshot.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct MailboxStatus {
    pub claimed: bool,
    pub pending: usize,
}

#[derive(Clone, Default, Deserialize, Serialize)]
pub struct MessageBatch {
    pub messages: Vec<Message>,
    /// Unix seconds at enqueue, kept separate from the adapter's message payload.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub queued_at: std::collections::BTreeMap<MessageId, u64>,
    pub remaining: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acked: Option<Vec<MessageId>>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct MessageDelivery {
    pub id: MessageId,
    pub queued: Vec<SessionId>,
    pub rejected: Vec<(SessionId, ErrorCode)>,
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

impl std::fmt::Debug for MessageBatch {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("MessageBatch")
            .field("count", &self.messages.len())
            .field("remaining", &self.remaining)
            .finish()
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Progress {
    Normal { percent: u8 },
    Paused { percent: Option<u8> },
    Error { percent: Option<u8> },
    Indeterminate,
}

impl Progress {
    pub fn percent(self) -> Option<u8> {
        match self {
            Self::Normal { percent } => Some(percent),
            Self::Paused { percent } | Self::Error { percent } => percent,
            Self::Indeterminate => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProgressSource {
    #[default]
    Cli,
    Osc,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ClearReason {
    Explicit,
    Expired,
    Reset,
    Exited,
}

/// Ordered helper metadata, independent of screen damage.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct ProgressSnapshot {
    pub revision: u64,
    pub progress: Option<Progress>,
    pub source: ProgressSource,
    pub reason: Option<ClearReason>,
}
