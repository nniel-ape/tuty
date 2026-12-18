use super::{Activity, SessionId};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

identifier!(WorkspaceId);
identifier!(TabId);
identifier!(SurfaceId);

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Tree {
    pub revision: u64,
    pub active: Option<WorkspaceId>,
    pub workspaces: Vec<Workspace>,
}
impl Tree {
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
    pub overlay: Vec<Tab>,
    pub active_tab: Option<TabId>,
    pub overlay_tab: Option<TabId>,
    pub overlay_visible: bool,
}
impl Workspace {
    pub fn tabs(&self) -> impl Iterator<Item = &Tab> {
        self.tabs.iter().chain(&self.overlay)
    }
    pub fn visible_tab(&self) -> Option<&Tab> {
        let id = if self.overlay_visible {
            self.overlay_tab
        } else {
            self.active_tab
        }?;
        self.tabs().find(|tab| tab.id == id)
    }
    pub fn focused(&self) -> Option<SurfaceId> {
        self.visible_tab().map(|tab| tab.focus)
    }
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Tab {
    pub id: TabId,
    pub name: String,
    /// Only unnamed launches follow the focused terminal's title.
    #[serde(default)]
    pub automatic_title: bool,
    pub left: SurfaceId,
    pub right: Option<SurfaceId>,
    pub focus: SurfaceId,
    /// Left pane width in thousandths of the split.
    pub ratio: u16,
}
impl Tab {
    pub fn surfaces(&self) -> impl Iterator<Item = SurfaceId> {
        std::iter::once(self.left).chain(self.right)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Layout {
    pub tree: Tree,
    /// Runtime references accompany the persisted surface metadata.
    pub surfaces: Vec<SurfaceInfo>,
    #[serde(default)]
    pub activity: BTreeMap<SessionId, Activity>,
    #[serde(default)]
    pub activity_revision: u64,
}
impl Layout {
    pub fn surface(&self, id: SurfaceId) -> Option<&SurfaceInfo> {
        self.surfaces.iter().find(|surface| surface.id == id)
    }
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SurfaceInfo {
    pub id: SurfaceId,
    pub directory: PathBuf,
    pub session: Option<SessionId>,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug, Deserialize, Serialize)]
#[serde(tag = "placement", rename_all = "snake_case")]
pub enum Placement {
    Tab,
    Overlay,
    Left { tab: TabId },
    Right { tab: TabId },
}

#[derive(Clone, PartialEq, Eq, Debug, Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum LayoutAction {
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
    ActivateWorkspace {
        workspace: WorkspaceId,
    },
    ActivateTab {
        workspace: WorkspaceId,
        tab: TabId,
    },
    Focus {
        surface: SurfaceId,
    },
    Overlay {
        workspace: WorkspaceId,
        visible: Option<bool>,
    },
    Move {
        surface: SurfaceId,
        placement: Placement,
    },
    MoveTab {
        workspace: WorkspaceId,
        tab: TabId,
        from_overlay: bool,
        to_overlay: bool,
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
    RenameTab {
        tab: TabId,
        name: String,
    },
    Close {
        surface: SurfaceId,
    },
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Launch {
    pub workspace: WorkspaceId,
    pub placement: Placement,
    pub name: Option<String>,
    pub program: Option<String>,
    pub args: Vec<String>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct LaunchInfo {
    pub surface: SurfaceId,
    pub session: super::SessionInfo,
}
