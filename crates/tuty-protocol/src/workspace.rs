use super::{Activity, SessionId};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

identifier!(WorkspaceId);
identifier!(TabId);
identifier!(SurfaceId);
identifier!(UndoId);
identifier!(RecentId);

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RecentKind {
    Tab,
    Workspace,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RecentItem {
    pub id: RecentId,
    pub kind: RecentKind,
    pub title: String,
    pub subtitle: String,
    pub closed_at: u64,
    pub workspace: WorkspaceId,
    pub sessions: Vec<SessionId>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SurfaceTarget {
    Active,
    Quick,
    Id {
        id: SurfaceId,
    },
    Pane {
        session: Option<SessionId>,
        id: SurfaceId,
    },
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Tree {
    pub revision: u64,
    pub active: Option<WorkspaceId>,
    pub workspaces: Vec<Workspace>,
    pub auxiliary_terminals: Vec<AuxiliaryTerminal>,
}
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Deserialize, Serialize)]
#[serde(tag = "scope", rename_all = "snake_case")]
pub enum AuxiliaryKey {
    Quick,
    ApplicationScratch,
    WorkspaceScratch { workspace: WorkspaceId },
    TabScratch { workspace: WorkspaceId, tab: TabId },
}

impl AuxiliaryKey {
    pub fn workspace(self) -> Option<WorkspaceId> {
        match self {
            Self::WorkspaceScratch { workspace } | Self::TabScratch { workspace, .. } => {
                Some(workspace)
            }
            Self::Quick | Self::ApplicationScratch => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct AuxiliaryTerminal {
    pub key: AuxiliaryKey,
    pub surface: SurfaceId,
}

impl Tree {
    pub fn auxiliary(&self, key: AuxiliaryKey) -> Option<SurfaceId> {
        self.auxiliary_terminals
            .iter()
            .find(|entry| entry.key == key)
            .map(|entry| entry.surface)
    }

    pub fn workspace(&self, id: WorkspaceId) -> Option<&Workspace> {
        self.workspaces.iter().find(|workspace| workspace.id == id)
    }
    pub fn active_workspace(&self) -> Option<&Workspace> {
        self.active.and_then(|id| self.workspace(id))
    }
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Workspace {
    pub id: WorkspaceId,
    pub name: String,
    pub root: PathBuf,
    pub tabs: Vec<Tab>,
    pub fullscreen_tools: Vec<SurfaceId>,
    pub active_tab: Option<TabId>,
    /// Saved sidebar disclosure. An unset workspace is collapsed until first shown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collapsed: Option<bool>,
}
impl Workspace {
    pub fn tabs(&self) -> impl Iterator<Item = &Tab> {
        self.tabs.iter()
    }
    pub fn surfaces(&self) -> impl Iterator<Item = SurfaceId> + '_ {
        self.tabs()
            .flat_map(Tab::surfaces)
            .chain(self.fullscreen_tools.iter().copied())
    }
    /// Capture every tab and fullscreen tool. A missing surface aborts capture,
    /// while an existing dormant pane has no bound session.
    pub fn close_snapshot(
        &self,
        session: impl Fn(SurfaceId) -> Option<Option<SessionId>>,
    ) -> Option<WorkspaceClose> {
        let mut targets = Vec::new();
        for tab in self.tabs() {
            targets.push(CloseTarget {
                workspace: self.id,
                tab: Some(tab.id),
                pane: None,
                bindings: tab
                    .surfaces()
                    .map(|id| Some((id, session(id)?)))
                    .collect::<Option<_>>()?,
            });
        }
        for &id in &self.fullscreen_tools {
            targets.push(CloseTarget {
                workspace: self.id,
                tab: None,
                pane: Some(id),
                bindings: vec![(id, None)],
            });
        }
        Some(WorkspaceClose {
            workspace: self.id,
            targets,
        })
    }

    pub fn visible_tab(&self) -> Option<&Tab> {
        let id = self.active_tab?;
        self.tabs().find(|tab| tab.id == id)
    }
    pub fn focused(&self) -> Option<SurfaceId> {
        self.visible_tab().map(|tab| tab.focus)
    }
}
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SplitAxis {
    /// A vertical divider places panes side by side.
    #[default]
    Vertical,
    /// A horizontal divider stacks panes.
    Horizontal,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SplitMode {
    On,
    Off,
    Toggle,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Tab {
    pub id: TabId,
    pub name: String,
    /// Follow surface titles in layout order, falling back to the stored name.
    #[serde(default)]
    pub automatic_title: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    pub left: SurfaceId,
    pub right: Option<SurfaceId>,
    #[serde(default)]
    pub split_axis: SplitAxis,
    #[serde(default)]
    pub split_hidden: bool,
    pub focus: SurfaceId,
    /// First pane fraction in thousandths of the split.
    pub ratio: u16,
}
impl Tab {
    pub fn surfaces(&self) -> impl Iterator<Item = SurfaceId> {
        std::iter::once(self.left).chain(self.right)
    }

    pub fn visible_surfaces(&self) -> impl Iterator<Item = SurfaceId> {
        let first = if self.split_hidden {
            self.focus
        } else {
            self.left
        };
        std::iter::once(first).chain(self.right.filter(|_| !self.split_hidden))
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct UndoableClose {
    #[serde(rename = "undoable_close")]
    pub id: UndoId,
    pub undo_tab: TabId,
    pub undo_title: String,
    pub undo_count: usize,
    pub undo_expires: std::time::SystemTime,
}

pub const CLOSE_GRACE: std::time::Duration = std::time::Duration::from_secs(10);

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Layout {
    pub tree: Tree,
    /// Runtime references accompany the persisted surface metadata.
    pub surfaces: Vec<SurfaceInfo>,
    #[serde(default)]
    pub activity: BTreeMap<SessionId, Activity>,
    /// Revision of the runtime projection, including activity and sidebar reveal requests.
    #[serde(default)]
    pub activity_revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sidebar_reveal: Option<SidebarReveal>,
    #[serde(flatten)]
    pub undoable_close: Option<UndoableClose>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recent_close: Option<RecentId>,
    #[serde(default)]
    pub recent_tab: Option<RecentId>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct SidebarReveal {
    pub workspace: WorkspaceId,
    pub sequence: u64,
}

impl Layout {
    pub fn surface(&self, id: SurfaceId) -> Option<&SurfaceInfo> {
        self.surfaces.iter().find(|surface| surface.id == id)
    }

    pub fn close_workspace(&self, id: WorkspaceId) -> Option<WorkspaceClose> {
        self.tree
            .workspace(id)?
            .close_snapshot(|id| self.surface(id).map(|s| s.session))
    }

    /// Capture every binding before a destructive command leaves the UI.
    /// A dormant pane has a surface but no live process to stop.
    pub fn close_target(
        &self,
        workspace: WorkspaceId,
        tab: TabId,
        pane: Option<SurfaceId>,
    ) -> Option<CloseTarget> {
        let project = self.tree.workspace(workspace)?;
        let row = project.tabs().find(|item| item.id == tab)?;
        let bindings = row
            .surfaces()
            .filter(|&id| pane.is_none_or(|only| only == id))
            .map(|id| Some((id, self.surface(id)?.session)))
            .collect::<Option<Vec<_>>>()?;
        (!bindings.is_empty()).then_some(CloseTarget {
            workspace,
            tab: Some(tab),
            pane,
            bindings,
        })
    }
    pub fn close_tool(&self, workspace: WorkspaceId, surface: SurfaceId) -> Option<CloseTarget> {
        self.tree
            .workspace(workspace)?
            .fullscreen_tools
            .contains(&surface)
            .then_some(CloseTarget {
                workspace,
                tab: None,
                pane: Some(surface),
                bindings: vec![(surface, None)],
            })
    }

    pub fn recheck_close(&self, target: &CloseTarget) -> bool {
        let current = match target.tab {
            Some(tab) => self.close_target(target.workspace, tab, target.pane),
            None => target
                .pane
                .and_then(|id| self.close_tool(target.workspace, id)),
        };
        current.as_ref() == Some(target)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct WorkspaceClose {
    pub workspace: WorkspaceId,
    pub targets: Vec<CloseTarget>,
}

/// A pending close is valid only for the same placement and process IDs.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct CloseTarget {
    pub workspace: WorkspaceId,
    pub tab: Option<TabId>,
    /// None means the entire tab, including both sides of a split.
    pub pane: Option<SurfaceId>,
    pub bindings: Vec<(SurfaceId, Option<SessionId>)>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SurfaceInfo {
    pub id: SurfaceId,
    pub directory: PathBuf,
    /// Only terminals can be bound to a session, including after a restart.
    pub extension: Option<Extension>,
    pub session: Option<SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_messages: Option<usize>,
}

/// Build-time registration identity and a fallback title for headless clients.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Extension {
    pub key: String,
    pub title: String,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug, Deserialize, Serialize)]
#[serde(tag = "placement", rename_all = "snake_case")]
pub enum Placement {
    Tab,
    Fullscreen,
    Left { tab: TabId },
    Right { tab: TabId },
    Bottom { tab: TabId },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Pane {
    Left,
    Right,
    Other,
}

/// Resolve the target against the workspace tree when applying the operation.
#[derive(Clone, PartialEq, Eq, Debug, Deserialize, Serialize)]
#[serde(tag = "operation", rename_all = "snake_case")]
pub enum TabControl {
    Select,
    Focus {
        pane: Pane,
    },
    Rename {
        name: String,
    },
    Context {
        /// A JSON null explicitly clears the context. The field is required.
        #[serde(deserialize_with = "Deserialize::deserialize")]
        text: Option<String>,
    },
    Swap,
    Resize {
        ratio: u16,
    },
    Grow {
        delta: i16,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Order {
    Up,
    Down,
    Top,
    Bottom,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Deserialize, Serialize)]
#[serde(tag = "destination", rename_all = "snake_case")]
pub enum TabMove {
    Workspace { id: WorkspaceId },
    Before { session: SessionId },
    After { session: SessionId },
    Relative { order: Order },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Deserialize, Serialize)]
#[serde(tag = "direction", rename_all = "snake_case")]
pub enum Navigate {
    Next,
    Previous,
    First,
    Last,
    Index { index: usize },
}

#[derive(Clone, PartialEq, Eq, Debug, Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum LayoutAction {
    /// Reveal this workspace's existing instance, or create it.
    OpenExtension {
        workspace: WorkspaceId,
        extension: Extension,
    },
    CreateWorkspace {
        root: PathBuf,
        name: Option<String>,
    },
    EnsureWorkspace {
        root: PathBuf,
    },
    CloseWorkspace {
        workspace: WorkspaceId,
    },
    ClearRecent,
    RenameWorkspace {
        workspace: WorkspaceId,
        name: String,
    },
    ActivateWorkspace {
        workspace: WorkspaceId,
    },
    /// Save the initial disclosure if this project is still active and unset.
    RememberWorkspaceExpanded {
        workspace: WorkspaceId,
    },
    SetWorkspaceCollapsed {
        workspace: WorkspaceId,
        collapsed: bool,
    },
    SetSidebarCollapsed {
        collapsed: bool,
    },
    ActivateTab {
        workspace: WorkspaceId,
        tab: TabId,
    },
    Focus {
        surface: SurfaceId,
    },
    ControlTab {
        session: Option<SessionId>,
        operation: TabControl,
    },
    Move {
        surface: SurfaceId,
        placement: Placement,
    },
    PromoteScratch {
        key: AuxiliaryKey,
        surface: SurfaceId,
        session: SessionId,
        workspace: WorkspaceId,
    },
    MoveSessionTabs {
        sessions: Vec<SessionId>,
        destination: TabMove,
    },
    NavigateTabs {
        direction: Navigate,
    },
    MoveWorkspace {
        workspace: Option<WorkspaceId>,
        order: Order,
    },
    NavigateWorkspaces {
        direction: Navigate,
    },
    MoveTab {
        workspace: WorkspaceId,
        tab: TabId,
        anchor: Option<TabId>,
        after: bool,
    },
    CloseTab {
        workspace: WorkspaceId,
        tab: TabId,
    },
    Resize {
        tab: TabId,
        ratio: u16,
    },
    SetSplitAxis {
        tab: TabId,
        axis: SplitAxis,
    },
    ToggleSplit {
        tab: TabId,
    },
    RenameTab {
        tab: TabId,
        name: String,
    },
    UseTerminalTitle {
        tab: TabId,
    },
    Close {
        surface: SurfaceId,
    },
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Launch {
    pub workspace: WorkspaceId,
    /// An explicit starting directory. Otherwise use the workspace root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<PathBuf>,
    pub placement: Placement,
    pub name: Option<String>,
    pub program: Option<String>,
    pub args: Vec<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(tag = "placement", rename_all = "snake_case")]
pub enum NewTabPlacement {
    Workspace { workspace: Option<WorkspaceId> },
    Before { session: Option<SessionId> },
    After { session: Option<SessionId> },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct NewTab {
    pub placement: NewTabPlacement,
    pub cwd: Option<PathBuf>,
    pub name: Option<String>,
    pub program: Option<String>,
    pub args: Vec<String>,
    #[serde(default)]
    pub background: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct LaunchInfo {
    pub surface: SurfaceId,
    pub session: super::SessionInfo,
}
