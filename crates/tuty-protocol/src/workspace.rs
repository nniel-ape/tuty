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
    pub fn visible_tab(&self) -> Option<&Tab> {
        let id = self.active_tab?;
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
    /// Follow the focused surface's title, falling back to the stored name.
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
    RenameWorkspace {
        workspace: WorkspaceId,
        name: String,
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
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct LaunchInfo {
    pub surface: SurfaceId,
    pub session: super::SessionInfo,
}
