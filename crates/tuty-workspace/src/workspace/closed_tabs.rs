//! Saved tab placement during the grace period for an undoable close.
use super::{Model, Store, Surface};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    time::{Duration, SystemTime},
};
use tuty_protocol::{
    AuxiliaryKey, AuxiliaryTerminal, EventTarget, LayoutAction, SessionId, SurfaceId, Tab, TabId,
    UndoId, WorkspaceId,
};

const CLOSE_GRACE: Duration = Duration::from_secs(10);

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
    pub(super) fn latest_undoable_close(&self) -> Option<UndoId> {
        let now = SystemTime::now();
        self.undoable_closes
            .iter()
            .filter(|(_, close)| close.expires > now)
            .max_by_key(|(_, close)| close.expires)
            .map(|(&id, _)| id)
    }

    pub(super) fn has_undoable_tabs(&self, workspace: WorkspaceId) -> bool {
        self.undoable_closes
            .values()
            .any(|close| close.tabs.iter().any(|tab| tab.workspace == workspace))
    }

    pub(super) fn check_surface_capacity(&self) -> Result<()> {
        let reserved: usize = self
            .undoable_closes
            .values()
            .flat_map(|close| &close.tabs)
            .map(|tab| tab.terminals.len() + usize::from(tab.scratch.is_some()))
            .sum();
        ensure!(
            self.surfaces.len() + reserved < 512,
            "surface limit reached"
        );
        Ok(())
    }

    pub fn save_undoable_close(&mut self, actions: &[LayoutAction]) -> Result<UndoId> {
        let targets = actions
            .iter()
            .map(|action| match action {
                LayoutAction::CloseTab { tab, .. } => Ok(*tab),
                _ => anyhow::bail!("only whole tabs can be reopened"),
            })
            .collect::<Result<BTreeSet<_>>>()?;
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
                    .collect::<Result<_>>()?;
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
        ensure!(
            tabs.len() == targets.len() && !tabs.is_empty(),
            "a tab changed before close"
        );
        let id = UndoId::new();
        self.undoable_closes.insert(
            id,
            DeferredClose {
                expires: SystemTime::now() + CLOSE_GRACE,
                tabs,
                preferred_tab: self.selection().0.filter(|tab| targets.contains(tab)),
            },
        );
        Ok(id)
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
        let mut restored = Vec::with_capacity(close.tabs.len());
        let mut selected = None;
        let mut last_inserted = None;
        for saved in close.tabs {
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
            if selected.is_none() || close.preferred_tab == Some(tab_id) {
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
