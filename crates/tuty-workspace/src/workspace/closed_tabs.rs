//! Recently closed layouts and the grace period for reopening live sessions.
use super::{Model, Store, Surface};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    time::{SystemTime, UNIX_EPOCH},
};
use tuty_protocol::{
    AuxiliaryKey, AuxiliaryTerminal, CLOSE_GRACE, EventTarget, LayoutAction, RecentId, RecentItem,
    RecentKind, SessionId, SurfaceId, Tab, TabId, UndoId, UndoableClose, Workspace, WorkspaceId,
};

const RECENT_LIMIT: usize = 20;

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct DeferredClose {
    expires: SystemTime,
    tabs: Vec<SavedTab>,
    preferred_tab: Option<TabId>,
}

#[derive(Clone, Deserialize, Serialize)]
struct SavedTab {
    workspace: WorkspaceId,
    index: usize,
    predecessor: Option<TabId>,
    successor: Option<TabId>,
    tab: Tab,
    terminals: Vec<(SurfaceId, Surface)>,
    scratch: Option<(AuxiliaryTerminal, Surface)>,
}

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct RecentClose {
    item: RecentItem,
    project: Workspace,
    tab: Option<SavedTab>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    tab_order: Vec<TabId>,
    undo: Option<UndoId>,
}

pub(crate) struct Reopened {
    pub item: RecentItem,
    pub targets: Vec<EventTarget>,
    pub shells: Vec<SurfaceId>,
}

impl Store {
    pub fn protected_close_sessions(&self) -> Vec<SessionId> {
        self.pending_close()
            .iter()
            .copied()
            .chain(
                self.model
                    .undoable_closes
                    .values()
                    .flat_map(|close| &close.tabs)
                    .flat_map(|tab| {
                        tab.terminals
                            .iter()
                            .map(|(_, surface)| surface)
                            .chain(tab.scratch.iter().map(|(_, surface)| surface))
                            .filter_map(|surface| surface.session)
                    }),
            )
            .collect()
    }

    pub fn expire_undoable_closes(&mut self) -> Result<()> {
        let now = SystemTime::now();
        if self
            .model
            .undoable_closes
            .values()
            .all(|close| close.expires > now)
        {
            return Ok(());
        }
        let mut next = self.model.clone();
        next.undoable_closes.retain(|_, close| {
            if close.expires > now {
                return true;
            }
            next.pending_close.extend(
                close
                    .tabs
                    .iter()
                    .flat_map(|tab| &tab.terminals)
                    .filter_map(|(_, surface)| surface.session),
            );
            false
        });
        self.commit(next)
    }
}

impl Model {
    pub(super) fn latest_undoable_close(&self) -> Option<UndoableClose> {
        let now = SystemTime::now();
        self.undoable_closes
            .iter()
            .filter(|(_, close)| close.expires > now)
            .max_by_key(|(_, close)| close.expires)
            .and_then(|(&id, close)| {
                let tab = close
                    .tabs
                    .iter()
                    .find(|saved| Some(saved.tab.id) == close.preferred_tab)
                    .or_else(|| close.tabs.first())?;
                Some(UndoableClose {
                    id,
                    undo_tab: tab.tab.id,
                    undo_title: tab.tab.name.clone(),
                    undo_count: close.tabs.len(),
                    undo_expires: close.expires,
                })
            })
    }

    pub(super) fn has_undoable_tabs(&self, workspace: WorkspaceId) -> bool {
        self.undoable_closes
            .values()
            .any(|close| close.tabs.iter().any(|tab| tab.workspace == workspace))
    }

    pub(super) fn check_surface_capacity(&self) -> Result<()> {
        self.reserve_surfaces(1)
    }

    fn reserve_surfaces(&self, count: usize) -> Result<()> {
        let reserved: usize = self
            .undoable_closes
            .values()
            .flat_map(|close| &close.tabs)
            .map(|tab| tab.terminals.len() + usize::from(tab.scratch.is_some()))
            .sum();
        ensure!(
            self.surfaces.len() + reserved + count <= 512,
            "surface limit reached"
        );
        Ok(())
    }

    fn capture_closed_tabs(&self, actions: &[LayoutAction]) -> Result<Vec<SavedTab>> {
        let targets = actions
            .iter()
            .filter_map(|action| match action {
                LayoutAction::CloseTab { tab, .. } => Some(*tab),
                _ => None,
            })
            .collect::<BTreeSet<_>>();
        if targets.is_empty() {
            return Ok(Vec::new());
        }
        let mut tabs = Vec::new();
        for workspace in &self.tree.workspaces {
            for (index, tab) in workspace.tabs.iter().enumerate() {
                if !targets.contains(&tab.id) {
                    continue;
                }
                let successor = workspace.tabs[index + 1..]
                    .iter()
                    .find(|other| !targets.contains(&other.id))
                    .map(|other| other.id);
                let predecessor = workspace.tabs[..index]
                    .iter()
                    .rev()
                    .find(|other| !targets.contains(&other.id))
                    .map(|other| other.id);
                let terminals = tab
                    .surfaces()
                    .map(|id| {
                        Ok((
                            id,
                            self.surfaces
                                .get(&id)
                                .context("unknown terminal surface")?
                                .clone(),
                        ))
                    })
                    .collect::<Result<Vec<_>>>()?;
                if terminals
                    .iter()
                    .any(|(_, surface)| surface.extension.is_some())
                {
                    continue;
                }
                let key = AuxiliaryKey::TabScratch {
                    workspace: workspace.id,
                    tab: tab.id,
                };
                let scratch = self
                    .tree
                    .auxiliary_terminals
                    .iter()
                    .find(|aux| aux.key == key)
                    .map(|aux| {
                        let surface = self
                            .surfaces
                            .get(&aux.surface)
                            .context("unknown scratch surface")?;
                        Ok::<_, anyhow::Error>((*aux, surface.clone()))
                    })
                    .transpose()?;
                tabs.push(SavedTab {
                    workspace: workspace.id,
                    index,
                    predecessor,
                    successor,
                    tab: tab.clone(),
                    terminals,
                    scratch,
                });
            }
        }
        Ok(tabs)
    }

    pub fn record_closes(
        &mut self,
        actions: &[LayoutAction],
        checked_close: bool,
        undoable: bool,
    ) -> Result<Option<UndoId>> {
        let tabs = if checked_close {
            self.capture_closed_tabs(actions)?
        } else {
            Vec::new()
        };
        let now = SystemTime::now();
        let undo = if undoable {
            ensure!(
                !tabs.is_empty() && tabs.len() == actions.len(),
                "a tab changed before close"
            );
            let id = UndoId::new();
            let selected = self.selection().0;
            self.undoable_closes.insert(
                id,
                DeferredClose {
                    expires: now + CLOSE_GRACE,
                    preferred_tab: selected.filter(|id| tabs.iter().any(|tab| tab.tab.id == *id)),
                    tabs: tabs.clone(),
                },
            );
            Some(id)
        } else {
            None
        };
        let closed_at = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
        for mut tab in tabs {
            let workspace = self.workspace(tab.workspace)?;
            let tab_order = workspace.tabs.iter().map(|tab| tab.id).collect();
            let project = empty_project(workspace);
            let item = RecentItem {
                id: RecentId::new(),
                kind: RecentKind::Tab,
                title: tab.tab.name.clone(),
                subtitle: project.name.clone(),
                closed_at,
                workspace: project.id,
                sessions: tab
                    .terminals
                    .iter()
                    .filter_map(|(_, surface)| surface.session)
                    .collect(),
            };
            for (_, surface) in &mut tab.terminals {
                surface.session = None;
            }
            tab.scratch = None;
            self.recent_closes.insert(
                0,
                RecentClose {
                    item,
                    project,
                    tab: Some(tab),
                    tab_order,
                    undo,
                },
            );
        }
        for action in actions {
            if let LayoutAction::CloseWorkspace { workspace } = action {
                let project = empty_project(self.workspace(*workspace)?);
                let item = RecentItem {
                    id: RecentId::new(),
                    kind: RecentKind::Workspace,
                    title: project.name.clone(),
                    subtitle: project.root.display().to_string(),
                    closed_at,
                    workspace: project.id,
                    sessions: Vec::new(),
                };
                self.recent_closes.insert(
                    0,
                    RecentClose {
                        item,
                        project,
                        tab: None,
                        tab_order: Vec::new(),
                        undo: None,
                    },
                );
            }
        }
        self.recent_closes.truncate(RECENT_LIMIT);
        Ok(undo)
    }

    pub fn undo_close(
        &mut self,
        id: UndoId,
        can_restore: impl Fn(SessionId) -> bool,
    ) -> Result<Vec<EventTarget>> {
        let close = self
            .undoable_closes
            .remove(&id)
            .filter(|close| close.expires > SystemTime::now())
            .context("the close is no longer undoable")?;
        self.recent_closes.retain(|entry| entry.undo != Some(id));
        self.restore_tabs(close.tabs, close.preferred_tab, can_restore)
    }

    pub fn recent(&self) -> Vec<RecentItem> {
        self.recent_closes
            .iter()
            .map(|entry| entry.item.clone())
            .collect()
    }

    pub(super) fn latest_recent_tab(&self) -> Option<RecentId> {
        self.recent_closes
            .iter()
            .find(|entry| entry.tab.is_some())
            .map(|entry| entry.item.id)
    }
    pub(super) fn latest_recent_close(&self) -> Option<RecentId> {
        self.recent_closes.first().map(|entry| entry.item.id)
    }

    pub fn clear_recent(&mut self) -> bool {
        let changed = !self.recent_closes.is_empty();
        self.recent_closes.clear();
        changed
    }

    pub fn open_recent(
        &mut self,
        target: Option<&str>,
        can_restore: impl Fn(SessionId) -> bool,
    ) -> Result<Reopened> {
        let index = if let Some(prefix) = target {
            let prefix = prefix.to_ascii_lowercase();
            let mut matches = self.recent_closes.iter().enumerate().filter(|(_, entry)| {
                !prefix.is_empty() && entry.item.id.to_string().starts_with(&prefix)
            });
            let (index, _) = matches.next().context("no such recently closed item")?;
            ensure!(
                matches.next().is_none(),
                "ambiguous recently closed item ID"
            );
            index
        } else {
            ensure!(!self.recent_closes.is_empty(), "no recently closed items");
            0
        };
        let entry = self.recent_closes.remove(index);
        let workspace = entry.project.id;
        if let Some(id) = entry
            .undo
            .filter(|id| self.undoable_closes.contains_key(id))
        {
            let targets = self.undo_close(id, can_restore)?;
            return Ok(Reopened {
                item: entry.item,
                targets,
                shells: Vec::new(),
            });
        }
        let mut targets = Vec::new();
        if self.tree.workspace(workspace).is_none() {
            ensure!(self.tree.workspaces.len() < 128, "workspace limit reached");
            let project_entry = self.recent_closes.iter().position(|other| {
                matches!(other.item.kind, RecentKind::Workspace)
                    && other.item.workspace == workspace
            });
            let project = match project_entry {
                Some(index) => self.recent_closes.remove(index).project,
                None => entry.project,
            };
            ensure!(
                project.root.is_dir(),
                "workspace directory no longer exists"
            );
            self.tree.workspaces.push(project);
        }
        let shells = if let Some(mut tab) = entry.tab {
            self.reserve_surfaces(tab.terminals.len())?;
            if tab.index < entry.tab_order.len() {
                // Earlier opens can make tabs from the same close batch valid anchors again.
                let workspace = self.workspace(workspace)?;
                let is_open = |id: &TabId| workspace.tabs.iter().any(|tab| tab.id == *id);
                tab.predecessor = entry.tab_order[..tab.index]
                    .iter()
                    .rev()
                    .copied()
                    .find(is_open);
                tab.successor = entry.tab_order[tab.index + 1..]
                    .iter()
                    .copied()
                    .find(is_open);
            }
            let shells = tab.tab.visible_surfaces().collect();
            targets = self.restore_tabs(vec![tab], None, |_| false)?;
            shells
        } else {
            self.apply(LayoutAction::ActivateWorkspace { workspace })?;
            targets.push(EventTarget {
                workspace: Some(workspace),
                ..Default::default()
            });
            Vec::new()
        };
        Ok(Reopened {
            item: entry.item,
            targets,
            shells,
        })
    }

    fn restore_tabs(
        &mut self,
        tabs: Vec<SavedTab>,
        preferred: Option<TabId>,
        can_restore: impl Fn(SessionId) -> bool,
    ) -> Result<Vec<EventTarget>> {
        let mut restored = Vec::with_capacity(tabs.len());
        let mut selected = None;
        let mut last_inserted = None;
        for saved in tabs {
            let tab_id = saved.tab.id;
            let workspace = self.workspace_mut(saved.workspace)?;
            let position = |id| workspace.tabs.iter().position(|tab| tab.id == id);
            let mut index = saved
                .successor
                .and_then(position)
                .or_else(|| saved.predecessor.and_then(position).map(|index| index + 1))
                .unwrap_or_else(|| saved.index.min(workspace.tabs.len()));
            // Keep the group's order even if surviving anchors have moved.
            if let Some((id, previous)) = last_inserted
                && id == saved.workspace
            {
                index = index.max(previous + 1);
            }
            workspace.tabs.insert(index, saved.tab);
            last_inserted = Some((saved.workspace, index));
            workspace.active_tab.get_or_insert(tab_id);
            if selected.is_none() || preferred == Some(tab_id) {
                selected = Some((saved.workspace, tab_id));
            }
            let mut surfaces = saved.terminals;
            if let Some((aux, surface)) = saved.scratch {
                self.tree.auxiliary_terminals.push(aux);
                surfaces.push((aux.surface, surface));
            }
            for (id, mut surface) in surfaces {
                if let Some(session) = surface.session {
                    self.detached_targets.remove(&session);
                    if !can_restore(session) {
                        surface.session = None;
                    }
                }
                self.surfaces.insert(id, surface);
            }
            restored.push(EventTarget {
                workspace: Some(saved.workspace),
                ..Default::default()
            });
        }
        let (workspace, tab) = selected.context("no tabs to reopen")?;
        self.activate_tab(workspace, tab)?;
        Ok(restored)
    }
}

fn empty_project(project: &Workspace) -> Workspace {
    Workspace {
        id: project.id,
        name: project.name.clone(),
        root: project.root.clone(),
        collapsed: project.collapsed,
        tabs: Vec::new(),
        fullscreen_tools: Vec::new(),
        active_tab: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undo_projection_retains_the_original_deadline_and_excludes_expired_ids() {
        let root = tempfile::tempdir().unwrap();
        let mut model = Model::default();
        model.create(root.path().to_owned(), None).unwrap();
        let workspace = model.tree.active.unwrap();
        let (surface, cwd) = model.ensure_main_tab(workspace).unwrap().unwrap();
        model.bind(surface, SessionId::new(), cwd).unwrap();
        let tab = model.workspace(workspace).unwrap().active_tab.unwrap();
        let action = LayoutAction::CloseTab { workspace, tab };
        let id = model
            .record_closes(std::slice::from_ref(&action), true, true)
            .unwrap()
            .unwrap();
        model.apply(action).unwrap();
        let projection = |model: &Model| {
            let bytes = serde_json::to_vec(&model.projection(None).unwrap()).unwrap();
            serde_json::from_slice::<tuty_protocol::Layout>(&bytes).unwrap()
        };
        let notice = projection(&model).undoable_close.unwrap();
        assert_eq!(
            (notice.id, notice.undo_tab, notice.undo_count),
            (id, tab, 1)
        );
        assert_eq!(notice.undo_expires, model.undoable_closes[&id].expires);
        model.undoable_closes.get_mut(&id).unwrap().expires = UNIX_EPOCH;
        assert!(projection(&model).undoable_close.is_none());
        assert!(model.undo_close(id, |_| true).is_err());
        assert!(projection(&model).recent_tab.is_some());
    }
}
