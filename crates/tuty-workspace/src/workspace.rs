//! Authoritative placement and restorable metadata. Live session IDs stay in memory.
mod closed_tabs;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io,
    path::{Path, PathBuf},
};
use tuty_protocol::{
    AuxiliaryKey, AuxiliaryTerminal, CloseTarget, EventTarget, Extension, Launch, Layout,
    LayoutAction, Navigate, NewTabPlacement, Order, Pane, Placement, SessionId, SplitAxis,
    SplitMode, SurfaceId, SurfaceInfo, SurfaceTarget, Tab, TabControl, TabId, TabMove, Tree,
    UndoId, Workspace, WorkspaceId,
};

#[derive(Clone, Default, Deserialize, Serialize)]
pub(super) struct Model {
    tree: Tree,
    surfaces: BTreeMap<SurfaceId, Surface>,
    #[serde(default)]
    pending_close: Vec<SessionId>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    undoable_closes: BTreeMap<UndoId, closed_tabs::DeferredClose>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    recent_closes: Vec<closed_tabs::RecentClose>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    detached_targets: BTreeMap<SessionId, EventTarget>,
}
#[derive(Clone, Deserialize, Serialize)]
struct Surface {
    directory: PathBuf,
    extension: Option<Extension>,
    #[serde(default)]
    session: Option<SessionId>,
}

pub(super) struct Store {
    path: PathBuf,
    pub model: Model,
}
impl Store {
    pub fn open(path: PathBuf) -> Result<Self> {
        let model = match File::open(&path) {
            Ok(file) => serde_json::from_reader(io::BufReader::new(file))
                .with_context(|| format!("read workspace layout at {}", path.display()))?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => Model::default(),
            Err(error) => return Err(error).context("open workspace layout"),
        };
        Ok(Self { path, model })
    }
    pub fn pending_close(&self) -> &[SessionId] {
        &self.model.pending_close
    }

    pub fn finish_close(&mut self, completed: &[SessionId]) -> Result<()> {
        if completed.is_empty() {
            return Ok(());
        }
        let mut next = self.model.clone();
        next.pending_close.retain(|id| !completed.contains(id));
        self.commit(next)
    }

    pub fn reconcile(&mut self, exists: impl Fn(SessionId) -> bool) -> Result<()> {
        let mut next = self.model.clone();
        let mut changed = false;
        for surface in next.surfaces.values_mut() {
            if surface.session.is_some_and(|id| !exists(id)) {
                surface.session = None;
                changed = true;
            }
        }
        let detached = next.detached_targets.len();
        next.detached_targets.retain(|id, _| exists(*id));
        if changed || detached != next.detached_targets.len() {
            self.commit(next)?;
        }
        Ok(())
    }

    pub fn checkpoint_directories(
        &mut self,
        directories: impl IntoIterator<Item = (SurfaceId, SessionId, PathBuf)>,
        exited_detached: &[SessionId],
    ) -> Result<Vec<EventTarget>> {
        let changes: Vec<_> = directories
            .into_iter()
            .filter(|(id, session, directory)| {
                self.model.surfaces.get(id).is_some_and(|surface| {
                    surface.session == Some(*session) && surface.directory != *directory
                })
            })
            .collect();
        if changes.is_empty() && exited_detached.is_empty() {
            return Ok(Vec::new());
        }
        let mut next = self.model.clone();
        for id in exited_detached {
            next.detached_targets.remove(id);
        }
        let mut targets = Vec::with_capacity(changes.len());
        for (id, session, directory) in changes {
            next.surfaces
                .get_mut(&id)
                .expect("checkpointed surface exists")
                .directory = directory;
            targets.push(EventTarget {
                workspace: next.owner(id)?,
                surface: Some(id),
                session: Some(session),
            });
        }
        self.commit(next)?;
        Ok(targets)
    }

    pub fn expand_workspace(&mut self, workspace: WorkspaceId) -> Result<()> {
        if self.model.workspace(workspace)?.collapsed != Some(false) {
            let mut next = self.model.clone();
            next.workspace_mut(workspace)?.collapsed = Some(false);
            self.commit(next)?;
        }
        Ok(())
    }

    pub fn commit(&mut self, next: Model) -> Result<()> {
        self.model = self.persist(next)?;
        Ok(())
    }

    /// During launch the binding must survive a crash before readers can use it.
    /// Hold the workspace mutation guard through publication or rollback.
    pub fn persist(&self, mut next: Model) -> Result<Model> {
        next.tree.revision = self.model.tree.revision + 1;
        let mut file = tempfile::NamedTempFile::new_in(
            self.path.parent().context("missing layout directory")?,
        )?;
        serde_json::to_writer(file.as_file_mut(), &next)?;
        file.as_file().sync_all()?;
        file.persist(&self.path).context("save workspace layout")?;
        Ok(next)
    }
}

pub(super) enum SplitChange {
    Unchanged,
    Updated(EventTarget),
    Launch { surface: SurfaceId, cwd: PathBuf },
}

impl Model {
    pub fn queue_close(&mut self, ids: impl IntoIterator<Item = SessionId>) {
        self.pending_close.extend(ids);
    }

    pub fn remember_detached_targets(&mut self, previous: &Self) {
        for (surface, id) in previous.bound_sessions() {
            if !self.has_binding(surface, id)
                && let Some(target) = previous.session_target(surface, id)
            {
                self.detached_targets.insert(id, target);
            }
        }
    }

    pub fn detached_target(&self, id: SessionId) -> Option<EventTarget> {
        self.detached_targets.get(&id).copied()
    }

    pub fn detached_sessions(&self) -> impl Iterator<Item = SessionId> + '_ {
        self.detached_targets.keys().copied()
    }

    pub fn has_binding(&self, surface: SurfaceId, session: SessionId) -> bool {
        self.surfaces
            .get(&surface)
            .is_some_and(|item| item.session == Some(session))
    }

    pub fn session_target(&self, surface: SurfaceId, session: SessionId) -> Option<EventTarget> {
        self.has_binding(surface, session).then(|| EventTarget {
            workspace: self.owner(surface).ok().flatten(),
            surface: Some(surface),
            session: Some(session),
        })
    }

    pub fn layout_target(&self, action: &LayoutAction) -> EventTarget {
        match *action {
            LayoutAction::OpenExtension { workspace, .. }
            | LayoutAction::ActivateWorkspace { workspace }
            | LayoutAction::RememberWorkspaceExpanded { workspace }
            | LayoutAction::SetWorkspaceCollapsed { workspace, .. }
            | LayoutAction::RenameWorkspace { workspace, .. }
            | LayoutAction::CloseWorkspace { workspace }
            | LayoutAction::ActivateTab { workspace, .. }
            | LayoutAction::MoveTab { workspace, .. }
            | LayoutAction::CloseTab { workspace, .. } => EventTarget {
                workspace: Some(workspace),
                ..Default::default()
            },
            LayoutAction::MoveWorkspace { workspace, .. } => EventTarget {
                workspace: workspace.or(self.tree.active),
                ..Default::default()
            },
            LayoutAction::PromoteScratch {
                workspace, surface, ..
            } => EventTarget {
                workspace: Some(workspace),
                surface: Some(surface),
                session: self.surfaces.get(&surface).and_then(|item| item.session),
            },
            LayoutAction::ControlTab { session, .. } => self.terminal_tab(session).map_or_else(
                |_| EventTarget::default(),
                |(workspace, tab)| self.tab_target(workspace, tab),
            ),
            LayoutAction::Focus { surface }
            | LayoutAction::Close { surface }
            | LayoutAction::Move { surface, .. } => EventTarget {
                workspace: self.locate(surface).ok().map(|(workspace, _)| workspace),
                surface: Some(surface),
                session: self
                    .surfaces
                    .get(&surface)
                    .and_then(|surface| surface.session),
            },
            LayoutAction::Resize { tab, .. }
            | LayoutAction::SetSplitAxis { tab, .. }
            | LayoutAction::ToggleSplit { tab }
            | LayoutAction::UseTerminalTitle { tab }
            | LayoutAction::RenameTab { tab, .. } => EventTarget {
                workspace: self
                    .tree
                    .workspaces
                    .iter()
                    .find(|item| item.tabs().any(|item| item.id == tab))
                    .map(|item| item.id),
                ..Default::default()
            },
            _ => EventTarget {
                workspace: self.tree.active,
                ..Default::default()
            },
        }
    }

    pub fn bound_sessions(&self) -> impl Iterator<Item = (SurfaceId, SessionId)> + use<'_> {
        self.surfaces
            .iter()
            .filter_map(|(&id, surface)| Some((id, surface.session?)))
    }

    pub fn owner(&self, surface: SurfaceId) -> Result<Option<WorkspaceId>> {
        if let Some(entry) = self
            .tree
            .auxiliary_terminals
            .iter()
            .find(|entry| entry.surface == surface)
        {
            return Ok(entry.key.workspace());
        }
        self.locate(surface).map(|(workspace, _)| Some(workspace))
    }

    pub fn revision(&self) -> u64 {
        self.tree.revision
    }

    /// Headless layout operations may detach terminals without ending their jobs.
    /// A native view requires the host's checked close path first.
    pub fn check_detach(&self, action: &LayoutAction) -> Result<()> {
        match *action {
            LayoutAction::Close { surface } => {
                self.restore(surface)?;
            }
            LayoutAction::CloseTab { workspace, tab } => {
                let row = self
                    .workspace(workspace)?
                    .tabs()
                    .find(|row| row.id == tab)
                    .context("unknown tab in workspace")?;
                for surface in row.surfaces() {
                    self.restore(surface)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    pub fn check_workspace_close(&self, target: &tuty_protocol::WorkspaceClose) -> Result<()> {
        let workspace = self.workspace(target.workspace)?;
        ensure!(
            workspace
                .close_snapshot(|id| self.surfaces.get(&id).map(|s| s.session))
                .as_ref()
                == Some(target),
            "The workspace changed. Check it before closing again."
        );
        Ok(())
    }

    pub fn close_action(&self, target: &CloseTarget) -> Result<LayoutAction> {
        let workspace = self
            .tree
            .workspace(target.workspace)
            .context("workspace closed")?;
        let Some(tab_id) = target.tab else {
            let surface = target.pane.context("missing fullscreen tool")?;
            ensure!(
                workspace.fullscreen_tools.contains(&surface)
                    && target.bindings == [(surface, None)]
                    && self
                        .surfaces
                        .get(&surface)
                        .is_some_and(|info| info.extension.is_some()),
                "fullscreen tool changed"
            );
            return Ok(LayoutAction::Close { surface });
        };
        let tab = workspace
            .tabs
            .iter()
            .find(|row| row.id == tab_id)
            .context("tab closed or moved")?;
        let surfaces = tab
            .surfaces()
            .filter(|&id| target.pane.is_none_or(|pane| pane == id));
        ensure!(
            !target.bindings.is_empty()
                && surfaces.eq(target.bindings.iter().map(|(id, _)| *id))
                && target.bindings.iter().all(|(id, session)| {
                    self.surfaces.get(id).is_some_and(|s| s.session == *session)
                }),
            "The tab or session changed. Check it before closing again."
        );
        Ok(match target.pane {
            Some(surface) => LayoutAction::Close { surface },
            None => LayoutAction::CloseTab {
                workspace: target.workspace,
                tab: tab_id,
            },
        })
    }

    pub fn close_tabs(&self, sessions: &[Option<SessionId>]) -> Result<Vec<CloseTarget>> {
        let mut seen = BTreeSet::new();
        let mut targets = Vec::new();
        for session in sessions
            .iter()
            .copied()
            .chain(sessions.is_empty().then_some(None))
        {
            let (workspace, tab) = self.terminal_tab(session)?;
            if seen.insert(tab.id) {
                let bindings = tab
                    .surfaces()
                    .map(|surface| Ok((surface, self.restore(surface)?.1)))
                    .collect::<Result<Vec<_>>>()?;
                targets.push(CloseTarget {
                    workspace,
                    tab: Some(tab.id),
                    pane: None,
                    bindings,
                });
            }
        }
        Ok(targets)
    }

    pub fn selection(&self) -> (Option<TabId>, EventTarget) {
        let workspace = self.tree.active_workspace();
        let tab = workspace.and_then(Workspace::visible_tab);
        let surface = tab.map(|tab| tab.focus);
        (
            tab.map(|tab| tab.id),
            EventTarget {
                workspace: workspace.map(|workspace| workspace.id),
                surface,
                session: surface.and_then(|surface| self.surfaces.get(&surface)?.session),
            },
        )
    }

    pub fn terminal_surface(&self, target: SurfaceTarget) -> Result<(SurfaceId, SessionId)> {
        let surface = match target {
            SurfaceTarget::Active => self.selection().1.surface.context("no active pane")?,
            SurfaceTarget::Quick => self
                .auxiliary(AuxiliaryKey::Quick)
                .context("quick terminal has not been opened")?,
            SurfaceTarget::Id { id } => id,
            SurfaceTarget::Pane { session, id } => {
                let (_, tab) = self.terminal_tab(session)?;
                ensure!(
                    tab.surfaces().any(|surface| surface == id),
                    "unknown pane ID in target tab: {id}"
                );
                id
            }
        };
        let session = self
            .surfaces
            .get(&surface)
            .context("unknown surface")?
            .session
            .context("surface has no terminal session")?;
        Ok((surface, session))
    }

    pub fn projection(&self, revision: Option<u64>) -> Option<Layout> {
        (revision != Some(self.tree.revision)).then(|| Layout {
            tree: self.tree.clone(),
            activity: Default::default(),
            activity_revision: 0,
            sidebar_reveal: None,
            undoable_close: self.latest_undoable_close(),
            recent_close: self.latest_recent_close(),
            recent_tab: self.latest_recent_tab(),
            surfaces: self
                .surfaces
                .iter()
                .map(|(&id, surface)| SurfaceInfo {
                    id,
                    directory: surface.directory.clone(),
                    extension: surface.extension.clone(),
                    pending_messages: None,
                    session: surface.session,
                })
                .collect(),
        })
    }

    /// Returns false for a no-op, so polling and repeated focus do not write to disk.
    pub fn apply(&mut self, action: LayoutAction) -> Result<bool> {
        match action {
            LayoutAction::OpenExtension {
                workspace,
                extension,
            } => {
                return self.open_extension(workspace, extension);
            }
            LayoutAction::EnsureWorkspace { root } => {
                if self.tree.active.is_some() {
                    return Ok(false);
                }
                self.create(root, None)?;
            }
            LayoutAction::CreateWorkspace { root, name } => self.create(root, name)?,
            LayoutAction::ClearRecent => return Ok(self.clear_recent()),
            LayoutAction::RenameWorkspace { workspace, name } => {
                let name = valid_name(name)?;
                let item = self.workspace_mut(workspace)?;
                let changed = item.name != name;
                item.name = name;
                return Ok(changed);
            }
            LayoutAction::CloseWorkspace { workspace } => {
                let item = self.workspace(workspace)?;
                ensure!(
                    item.tabs.is_empty() && item.fullscreen_tools.is_empty(),
                    "close the workspace's surfaces first"
                );
                ensure!(
                    !self.has_undoable_tabs(workspace),
                    "workspace has tabs awaiting close"
                );
                self.remove_auxiliary(|key| key.workspace() == Some(workspace));
                self.tree.workspaces.retain(|item| item.id != workspace);
                if self.tree.active == Some(workspace) {
                    self.tree.active = self.tree.workspaces.last().map(|item| item.id);
                }
            }
            LayoutAction::ActivateWorkspace { workspace } => {
                let item = self.workspace_mut(workspace)?;
                let needs_tab = item.active_tab.is_none() && !item.tabs.is_empty();
                if needs_tab {
                    item.active_tab = item.tabs.first().map(|tab| tab.id);
                }
                return Ok((self.tree.active.replace(workspace) != Some(workspace)) || needs_tab);
            }
            LayoutAction::RememberWorkspaceExpanded { workspace } => {
                if self.tree.active != Some(workspace) {
                    return Ok(false);
                }
                let item = self.workspace_mut(workspace)?;
                if item.collapsed.is_some() {
                    return Ok(false);
                }
                item.collapsed = Some(false);
            }
            LayoutAction::SetWorkspaceCollapsed {
                workspace,
                collapsed,
            } => {
                let item = self.workspace_mut(workspace)?;
                return Ok(item.collapsed.replace(collapsed) != Some(collapsed));
            }
            LayoutAction::SetSidebarCollapsed { collapsed } => {
                let active = self.tree.active;
                let mut changed = false;
                for workspace in &mut self.tree.workspaces {
                    let collapsed = collapsed && Some(workspace.id) != active;
                    changed |= workspace.collapsed.replace(collapsed) != Some(collapsed);
                }
                return Ok(changed);
            }
            LayoutAction::ActivateTab { workspace, tab } => {
                return self.activate_tab(workspace, tab);
            }
            LayoutAction::ControlTab { session, operation } => {
                return self.control_tab(session, operation);
            }
            LayoutAction::Focus { surface } => {
                let (workspace, tab) = self.locate(surface)?;
                let Some(tab) = tab else {
                    return Ok(self.tree.active.replace(workspace) != Some(workspace));
                };
                let was_activated = self.activate_tab(workspace, tab)?;
                let tab = self.tab_mut(tab)?;
                let changed = tab.focus != surface;
                tab.focus = surface;
                return Ok(changed || was_activated);
            }
            LayoutAction::Move { surface, placement } => {
                let (workspace, source) = self.locate(surface)?;
                let extension = self
                    .surfaces
                    .get(&surface)
                    .and_then(|s| s.extension.clone());
                let item = self.workspace_mut(workspace)?;
                if placement == Placement::Fullscreen {
                    ensure!(extension.is_some(), "only tools can move to fullscreen");
                    if source.is_none() {
                        return Ok(false);
                    }
                    remove(item, surface)?;
                    item.fullscreen_tools.push(surface);
                    self.detach_orphaned_scratch(workspace, source);
                    self.tree.active = Some(workspace);
                    return Ok(true);
                }
                let (name, automatic_title) = if let Some(source) = source {
                    let tab = item
                        .tabs()
                        .find(|tab| tab.id == source)
                        .context("unknown source tab")?;
                    if let Placement::Left { tab }
                    | Placement::Right { tab }
                    | Placement::Bottom { tab } = placement
                        && tab == source
                    {
                        let tab = self.tab_mut(source)?;
                        if let Some(right) = tab.right
                            && ((matches!(placement, Placement::Left { .. }) && right == surface)
                                || (matches!(
                                    placement,
                                    Placement::Right { .. } | Placement::Bottom { .. }
                                ) && tab.left == surface))
                        {
                            swap_split(tab, right);
                            return Ok(true);
                        }
                        return Ok(false);
                    }
                    match extension {
                        Some(extension) if tab.right.is_some() => (extension.title, true),
                        _ => (tab.name.clone(), tab.automatic_title),
                    }
                } else {
                    (
                        extension.context("fullscreen surface has no tool")?.title,
                        true,
                    )
                };
                remove(item, surface)?;
                let tab = place(item, surface, name, automatic_title, placement)?;
                self.activate_tab(workspace, tab)?;
                self.detach_orphaned_scratch(workspace, source);
            }
            LayoutAction::PromoteScratch {
                key,
                surface,
                session,
                workspace,
            } => {
                ensure!(
                    key != AuxiliaryKey::Quick
                        && key.workspace().is_none_or(|owner| owner == workspace)
                        && self.tree.auxiliary(key) == Some(surface)
                        && self
                            .surfaces
                            .get(&surface)
                            .is_some_and(|item| item.session == Some(session)),
                    "scratch terminal placement or session changed"
                );
                let tab = place(
                    self.workspace_mut(workspace)?,
                    surface,
                    "Scratch".into(),
                    false,
                    Placement::Tab,
                )?;
                self.tree
                    .auxiliary_terminals
                    .retain(|entry| entry.key != key);
                self.activate_tab(workspace, tab)?;
            }
            LayoutAction::MoveSessionTabs {
                sessions,
                destination,
            } => {
                return self.move_session_tabs(&sessions, destination);
            }
            LayoutAction::NavigateTabs { direction } => {
                let current = self.selection().0;
                let tabs: Vec<_> = self
                    .tree
                    .workspaces
                    .iter()
                    .flat_map(|workspace| workspace.tabs().map(|tab| (workspace.id, tab.id)))
                    .collect();
                let index = navigated_index(
                    direction,
                    tabs.iter().position(|(_, tab)| Some(*tab) == current),
                    tabs.len(),
                )?;
                let (workspace, tab) = tabs[index];
                return self.activate_tab(workspace, tab);
            }
            LayoutAction::MoveWorkspace { workspace, order } => {
                let workspace = workspace
                    .or(self.tree.active)
                    .context("no active workspace")?;
                let index = self
                    .tree
                    .workspaces
                    .iter()
                    .position(|item| item.id == workspace)
                    .context("unknown workspace")?;
                let destination = reordered_index(order, index, self.tree.workspaces.len());
                if index == destination {
                    return Ok(false);
                }
                let item = self.tree.workspaces.remove(index);
                self.tree.workspaces.insert(destination, item);
            }
            LayoutAction::NavigateWorkspaces { direction } => {
                ensure!(
                    self.tree.workspaces.len() > 1 || self.tree.active.is_none(),
                    "no other workspace to navigate to"
                );
                let index = self
                    .tree
                    .workspaces
                    .iter()
                    .position(|item| Some(item.id) == self.tree.active);
                let destination = navigated_index(direction, index, self.tree.workspaces.len())?;
                return self.apply(LayoutAction::ActivateWorkspace {
                    workspace: self.tree.workspaces[destination].id,
                });
            }
            LayoutAction::MoveTab {
                workspace,
                tab,
                anchor,
                after,
            } => {
                let item = self.workspace_mut(workspace)?;
                let position = |id| {
                    item.tabs
                        .iter()
                        .position(|tab| tab.id == id)
                        .context("tab is no longer in this workspace")
                };
                let index = position(tab)?;
                if anchor == Some(tab) {
                    return Ok(false);
                }
                let insertion = match anchor {
                    Some(anchor) => position(anchor)? + usize::from(after),
                    None => item.tabs.len(),
                };
                let insertion = insertion - usize::from(index < insertion);
                if insertion == index {
                    return Ok(false);
                }
                let moved = item.tabs.remove(index);
                item.tabs.insert(insertion, moved);
            }
            LayoutAction::CloseTab { workspace, tab } => {
                let item = self.workspace_mut(workspace)?;
                let index = item
                    .tabs
                    .iter()
                    .position(|entry| entry.id == tab)
                    .context("unknown tab in workspace")?;
                let tab = take_tab(item, index);
                self.remove_auxiliary(|key| {
                    key == AuxiliaryKey::TabScratch {
                        workspace,
                        tab: tab.id,
                    }
                });
                for surface in tab.surfaces() {
                    self.surfaces.remove(&surface);
                }
            }
            LayoutAction::Resize { tab, ratio } => {
                ensure!((100..=900).contains(&ratio), "split ratio must be 100–900");
                let tab = self.tab_mut(tab)?;
                ensure!(tab.right.is_some(), "tab has no split");
                let changed = tab.ratio != ratio;
                tab.ratio = ratio;
                return Ok(changed);
            }
            LayoutAction::SetSplitAxis { tab, axis } => {
                let tab = self.tab_mut(tab)?;
                ensure!(tab.right.is_some(), "tab has no split");
                let changed = tab.split_axis != axis;
                tab.split_axis = axis;
                return Ok(changed);
            }
            LayoutAction::ToggleSplit { tab } => {
                let tab = self.tab_mut(tab)?;
                ensure!(tab.right.is_some(), "tab has no split");
                tab.split_hidden = !tab.split_hidden;
                return Ok(true);
            }
            LayoutAction::RenameTab { tab, name } => {
                let name = valid_name(name)?;
                let tab = self.tab_mut(tab)?;
                let changed = tab.name != name || tab.automatic_title;
                tab.automatic_title = false;
                tab.name = name;
                return Ok(changed);
            }
            LayoutAction::UseTerminalTitle { tab } => {
                let focus = self.tab_mut(tab)?.focus;
                self.restore(focus)?;
                let tab = self.tab_mut(tab)?;
                if tab.automatic_title {
                    return Ok(false);
                }
                tab.automatic_title = true;
                tab.name = "Terminal".into();
            }
            LayoutAction::Close { surface } => {
                let (workspace, tab) = self.locate(surface)?;
                let item = self.workspace_mut(workspace)?;
                remove(item, surface)?;
                self.detach_orphaned_scratch(workspace, tab);
                self.surfaces.remove(&surface);
            }
        }
        Ok(true)
    }

    fn create(&mut self, root: PathBuf, name: Option<String>) -> Result<()> {
        let root = root.canonicalize().context("resolve workspace root")?;
        ensure!(root.is_dir(), "workspace root is not a directory");
        let name = valid_name(name.unwrap_or_else(|| {
            root.file_name()
                .unwrap_or(root.as_os_str())
                .to_string_lossy()
                .into_owned()
        }))?;
        ensure!(self.tree.workspaces.len() < 128, "workspace limit reached");
        let id = WorkspaceId::new();
        self.tree.workspaces.push(Workspace {
            id,
            name,
            root,
            tabs: Vec::new(),
            fullscreen_tools: Vec::new(),
            active_tab: None,
            collapsed: None,
        });
        self.tree.active = Some(id);
        Ok(())
    }

    fn open_extension(&mut self, workspace: WorkspaceId, extension: Extension) -> Result<bool> {
        ensure!(
            !extension.key.is_empty()
                && extension.key.len() <= 64
                && extension
                    .key
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_')),
            "invalid extension key"
        );
        let project = self.workspace(workspace)?;
        let existing = project.surfaces().find(|id| {
            self.surfaces
                .get(id)
                .and_then(|s| s.extension.as_ref())
                .is_some_and(|e| e.key == extension.key)
        });
        if let Some(surface) = existing {
            return self.apply(LayoutAction::Focus { surface });
        }
        self.check_surface_capacity()?;
        let directory = project.root.clone();
        let surface = SurfaceId::new();
        self.workspace_mut(workspace)?
            .fullscreen_tools
            .push(surface);
        self.surfaces.insert(
            surface,
            Surface {
                directory,
                extension: Some(extension),
                session: None,
            },
        );
        self.tree.active = Some(workspace);
        Ok(true)
    }

    pub fn auxiliary(&self, key: AuxiliaryKey) -> Option<SurfaceId> {
        self.tree.auxiliary(key)
    }

    pub fn auxiliary_directory(&self, key: AuxiliaryKey) -> Result<Option<&Path>> {
        let project = match key.workspace() {
            Some(workspace) => Some(self.workspace(workspace)?),
            None => self.tree.active_workspace(),
        };
        if let AuxiliaryKey::TabScratch { tab, .. } = key {
            ensure!(
                project.is_some_and(|workspace| workspace.tabs().any(|entry| entry.id == tab)),
                "scratch owner tab closed"
            );
        }
        Ok(project.map(|project| project.root.as_path()))
    }

    pub fn add_auxiliary(&mut self, key: AuxiliaryKey, directory: PathBuf) -> Result<SurfaceId> {
        self.check_surface_capacity()?;
        let surface = SurfaceId::new();
        self.surfaces.insert(
            surface,
            Surface {
                directory,
                extension: None,
                session: None,
            },
        );
        self.tree
            .auxiliary_terminals
            .push(AuxiliaryTerminal { key, surface });
        Ok(surface)
    }

    fn detach_orphaned_scratch(&mut self, workspace: WorkspaceId, tab: Option<TabId>) {
        if let Some(tab) = tab
            && self
                .tree
                .workspace(workspace)
                .is_some_and(|project| project.tabs().all(|entry| entry.id != tab))
        {
            self.remove_auxiliary(|key| key == AuxiliaryKey::TabScratch { workspace, tab });
        }
    }

    fn remove_auxiliary(&mut self, matches: impl Fn(AuxiliaryKey) -> bool) {
        self.tree.auxiliary_terminals.retain(|entry| {
            if matches(entry.key) {
                self.surfaces.remove(&entry.surface);
                false
            } else {
                true
            }
        });
    }

    pub fn configure_split(
        &mut self,
        session: Option<SessionId>,
        mode: SplitMode,
        axis: Option<SplitAxis>,
    ) -> Result<SplitChange> {
        let (workspace, tab) = self.terminal_tab(session)?;
        let should_show = match mode {
            SplitMode::On => true,
            SplitMode::Off => false,
            SplitMode::Toggle => tab.right.is_none() || tab.split_hidden,
        };
        let id = tab.id;
        let target = self.tab_target(workspace, tab);
        if tab.right.is_some() {
            let axis = axis.unwrap_or(tab.split_axis);
            let hidden = !should_show;
            if tab.split_hidden == hidden && tab.split_axis == axis {
                return Ok(SplitChange::Unchanged);
            }
            let tab = self.tab_mut(id)?;
            tab.split_hidden = hidden;
            tab.split_axis = axis;
            return Ok(SplitChange::Updated(target));
        }
        if !should_show {
            return Ok(SplitChange::Unchanged);
        }
        self.check_surface_capacity()?;
        let cwd = self.workspace(workspace)?.root.clone();
        let surface = SurfaceId::new();
        let tab = self.tab_mut(id)?;
        tab.right = Some(surface);
        tab.split_axis = axis.unwrap_or_default();
        tab.focus = surface;
        tab.ratio = 500;
        self.surfaces.insert(
            surface,
            Surface {
                directory: cwd.clone(),
                extension: None,
                session: None,
            },
        );
        Ok(SplitChange::Launch { surface, cwd })
    }

    pub fn check_split_close(&self, target: &CloseTarget) -> Result<()> {
        let tab = self
            .workspace(target.workspace)?
            .tabs()
            .find(|tab| Some(tab.id) == target.tab)
            .context("unknown split tab")?;
        let right = tab
            .right
            .filter(|right| Some(*right) == target.pane)
            .context("split pane changed before close")?;
        self.restore(right)?;
        Ok(())
    }

    pub fn add(
        &mut self,
        launch: &Launch,
        directory: PathBuf,
        background: bool,
    ) -> Result<(SurfaceId, TabId)> {
        self.check_surface_capacity()?;
        let name = valid_name(launch.name.clone().unwrap_or_else(|| "Terminal".into()))?;
        let surface = SurfaceId::new();
        let item = self.workspace_mut(launch.workspace)?;
        let tab = place(item, surface, name, launch.name.is_none(), launch.placement)?;
        self.surfaces.insert(
            surface,
            Surface {
                directory,
                extension: None,
                session: None,
            },
        );
        if !background {
            self.activate_tab(launch.workspace, tab)?;
        }
        Ok((surface, tab))
    }

    pub fn add_peer(&mut self, session: SessionId, directory: &Path) -> Result<SurfaceId> {
        ensure!(
            directory.is_absolute() && directory.is_dir(),
            "expected an existing absolute terminal directory"
        );
        let (workspace, tab) = self.terminal_tab(Some(session))?;
        let left = tab.left;
        ensure!(
            self.surfaces.get(&left).and_then(|surface| surface.session) == Some(session),
            "peer launch requires the primary terminal"
        );
        let launch = Launch {
            workspace,
            cwd: None,
            placement: Placement::Right { tab: tab.id },
            name: None,
            program: None,
            args: Vec::new(),
        };
        let (surface, tab) = self.add(&launch, directory.to_path_buf(), true)?;
        // Split placement focuses the new pane. Keep the primary selected locally
        // without activating the target tab or its workspace.
        self.tab_mut(tab)?.focus = left;
        Ok(surface)
    }

    pub fn new_tab_location(
        &self,
        placement: NewTabPlacement,
    ) -> Result<(WorkspaceId, Option<TabId>, bool)> {
        match placement {
            NewTabPlacement::Workspace { workspace } => Ok((
                workspace
                    .or(self.tree.active)
                    .context("no active workspace")?,
                None,
                true,
            )),
            NewTabPlacement::Before { session } | NewTabPlacement::After { session } => {
                let (workspace, tab) = self.terminal_tab(session)?;
                Ok((
                    workspace,
                    Some(tab.id),
                    matches!(placement, NewTabPlacement::After { .. }),
                ))
            }
        }
    }

    pub fn duplicate_source(
        &self,
        session: Option<SessionId>,
    ) -> Result<(&Path, Option<SessionId>)> {
        let (_, tab) = self.terminal_tab(session)?;
        std::iter::once(tab.focus)
            .chain(tab.surfaces().filter(|&surface| surface != tab.focus))
            .find_map(|surface| self.restore(surface).ok())
            .context("tab has no terminal to duplicate")
    }

    pub fn bind(&mut self, surface: SurfaceId, id: SessionId, directory: PathBuf) -> Result<()> {
        let surface = self.surfaces.get_mut(&surface).context("unknown surface")?;
        ensure!(surface.extension.is_none(), "expected a terminal");
        surface.session = Some(id);
        surface.directory = directory;
        Ok(())
    }
    pub fn restore(&self, id: SurfaceId) -> Result<(&Path, Option<SessionId>)> {
        let surface = self.surfaces.get(&id).context("unknown surface")?;
        ensure!(surface.extension.is_none(), "expected a terminal");
        Ok((&surface.directory, surface.session))
    }

    pub fn ensure_main_tab(
        &mut self,
        workspace: WorkspaceId,
    ) -> Result<Option<(SurfaceId, PathBuf)>> {
        if self.tree.active != Some(workspace) {
            return Ok(None);
        }
        let item = self.workspace(workspace)?;
        if !item.tabs.is_empty() {
            return Ok(None);
        }
        self.new_terminal_tab(workspace).map(Some)
    }

    pub fn new_terminal_tab(&mut self, workspace: WorkspaceId) -> Result<(SurfaceId, PathBuf)> {
        let cwd = self.workspace(workspace)?.root.clone();
        let (surface, _) = self.add(
            &Launch {
                cwd: None,
                workspace,
                placement: Placement::Tab,
                name: None,
                program: None,
                args: Vec::new(),
            },
            cwd.clone(),
            false,
        )?;
        Ok((surface, cwd))
    }

    pub fn workspace(&self, id: WorkspaceId) -> Result<&Workspace> {
        self.tree.workspace(id).context("unknown workspace")
    }
    fn workspace_mut(&mut self, id: WorkspaceId) -> Result<&mut Workspace> {
        self.tree
            .workspaces
            .iter_mut()
            .find(|item| item.id == id)
            .context("unknown workspace")
    }
    fn tab_mut(&mut self, id: TabId) -> Result<&mut Tab> {
        self.tree
            .workspaces
            .iter_mut()
            .flat_map(|workspace| workspace.tabs.iter_mut())
            .find(|tab| tab.id == id)
            .context("unknown tab")
    }
    pub(super) fn locate(&self, surface: SurfaceId) -> Result<(WorkspaceId, Option<TabId>)> {
        self.tree
            .workspaces
            .iter()
            .find_map(|workspace| {
                workspace
                    .tabs()
                    .find(|tab| tab.surfaces().any(|id| id == surface))
                    .map(|tab| (workspace.id, Some(tab.id)))
                    .or_else(|| {
                        workspace
                            .fullscreen_tools
                            .contains(&surface)
                            .then_some((workspace.id, None))
                    })
            })
            .context("unknown surface")
    }
    fn move_session_tabs(&mut self, sessions: &[SessionId], destination: TabMove) -> Result<bool> {
        ensure!(sessions.len() <= 512, "too many move targets");
        let mut sources = Vec::new();
        let mut seen = BTreeSet::new();
        for session in sessions
            .iter()
            .copied()
            .map(Some)
            .chain(sessions.is_empty().then_some(None))
        {
            let (workspace, tab) = self.terminal_tab(session)?;
            if seen.insert(tab.id) {
                sources.push((workspace, tab.id));
            }
        }
        let (destination_workspace, anchor, after) = match destination {
            TabMove::Workspace { id } => (id, None, true),
            TabMove::Before { session } | TabMove::After { session } => {
                let (workspace, tab) = self.terminal_tab(Some(session))?;
                if seen.contains(&tab.id) {
                    ensure!(sources.len() == 1, "anchor is one of the tabs being moved");
                    return Ok(false);
                }
                (
                    workspace,
                    Some(tab.id),
                    matches!(destination, TabMove::After { .. }),
                )
            }
            TabMove::Relative { order } => {
                ensure!(
                    sessions.len() <= 1,
                    "relative moves require a single target"
                );
                let (workspace, tab) = sources[0];
                let items = &self.workspace(workspace)?.tabs;
                let index = items
                    .iter()
                    .position(|item| item.id == tab)
                    .context("unknown tab")?;
                let destination = reordered_index(order, index, items.len());
                if index == destination {
                    return Ok(false);
                }
                return self.apply(LayoutAction::MoveTab {
                    workspace,
                    tab,
                    anchor: Some(items[destination].id),
                    after: destination > index,
                });
            }
        };
        if let [(workspace, tab)] = sources.as_slice()
            && *workspace == destination_workspace
        {
            return self.apply(LayoutAction::MoveTab {
                workspace: *workspace,
                tab: *tab,
                anchor,
                after,
            });
        }
        let destination = self.workspace(destination_workspace)?;
        let destination_was_empty = destination.tabs.is_empty();
        let original_order: Vec<_> = destination.tabs().map(|tab| tab.id).collect();
        let selections: Vec<_> = self
            .tree
            .workspaces
            .iter()
            .filter_map(|workspace| workspace.active_tab.map(|tab| (workspace.id, tab)))
            .collect();
        let (selected, _) = self.selection();
        for &(workspace, id) in &sources {
            if workspace != destination_workspace {
                let tab = self
                    .workspace(workspace)?
                    .tabs()
                    .find(|tab| tab.id == id)
                    .context("unknown tab")?;
                ensure!(
                    tab.surfaces().all(|surface| self
                        .surfaces
                        .get(&surface)
                        .is_some_and(|info| info.extension.is_none())),
                    "move native tools out of the tab before transferring it to another workspace"
                );
            }
        }

        let mut moved = Vec::with_capacity(sources.len());
        for (workspace, id) in sources {
            let source = self.workspace_mut(workspace)?;
            let index = source
                .tabs
                .iter()
                .position(|tab| tab.id == id)
                .context("unknown tab")?;
            moved.push(take_tab(source, index));
            if workspace != destination_workspace {
                for entry in &mut self.tree.auxiliary_terminals {
                    if entry.key == (AuxiliaryKey::TabScratch { workspace, tab: id }) {
                        entry.key = AuxiliaryKey::TabScratch {
                            workspace: destination_workspace,
                            tab: id,
                        };
                    }
                }
            }
        }
        let item = self.workspace_mut(destination_workspace)?;
        let insertion = match anchor {
            Some(anchor) => {
                item.tabs
                    .iter()
                    .position(|tab| tab.id == anchor)
                    .context("unknown anchor")?
                    + usize::from(after)
            }
            None => item.tabs.len(),
        };
        item.tabs.splice(insertion..insertion, moved);
        let reordered = item.tabs.iter().map(|tab| tab.id).ne(original_order);
        for (workspace, tab) in selections {
            let item = self.workspace_mut(workspace)?;
            if item.tabs.iter().any(|entry| entry.id == tab) {
                item.active_tab = Some(tab);
            }
        }
        if destination_was_empty {
            let item = self.workspace_mut(destination_workspace)?;
            item.active_tab = item.tabs.first().map(|tab| tab.id);
        }
        if let Some(selected) = selected.filter(|tab| seen.contains(tab)) {
            self.activate_tab(destination_workspace, selected)?;
        }
        Ok(reordered)
    }

    fn terminal_tab(&self, session: Option<SessionId>) -> Result<(WorkspaceId, &Tab)> {
        if let Some(session) = session {
            let surface = self
                .surfaces
                .iter()
                .find_map(|(&id, surface)| (surface.session == Some(session)).then_some(id))
                .context("session has no workspace tab")?;
            let (workspace, tab) = self.locate(surface)?;
            let tab = tab.context("session has no workspace tab")?;
            let item = self.workspace(workspace)?;
            return Ok((
                workspace,
                item.tabs()
                    .find(|item| item.id == tab)
                    .context("unknown tab")?,
            ));
        }
        let workspace = self
            .tree
            .active_workspace()
            .context("no active workspace")?;
        Ok((
            workspace.id,
            workspace.visible_tab().context("no active tab")?,
        ))
    }

    fn tab_target(&self, workspace: WorkspaceId, tab: &Tab) -> EventTarget {
        EventTarget {
            workspace: Some(workspace),
            surface: Some(tab.focus),
            session: self
                .surfaces
                .get(&tab.focus)
                .and_then(|surface| surface.session),
        }
    }

    fn control_tab(&mut self, session: Option<SessionId>, operation: TabControl) -> Result<bool> {
        let (workspace, tab) = self.terminal_tab(session)?;
        let id = tab.id;
        let action = match operation {
            TabControl::Select => LayoutAction::ActivateTab { workspace, tab: id },
            TabControl::Rename { name } => LayoutAction::RenameTab { tab: id, name },
            TabControl::Context { text } => {
                let context = text
                    .map(|text| {
                        ensure!(
                            !text
                                .chars()
                                .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')),
                            "context must be a single printable line"
                        );
                        let text = text.trim();
                        ensure!(
                            !text.is_empty() && text.len() <= 256,
                            "context must contain 1 to 256 UTF-8 bytes"
                        );
                        Ok(text.to_owned())
                    })
                    .transpose()?;
                let tab = self.tab_mut(id)?;
                if tab.context == context {
                    return Ok(false);
                }
                tab.context = context;
                return Ok(true);
            }
            TabControl::Resize { ratio } => LayoutAction::Resize { tab: id, ratio },
            TabControl::Grow { delta } => LayoutAction::Resize {
                tab: id,
                ratio: tab.ratio.saturating_add_signed(delta).clamp(100, 900),
            },
            TabControl::Focus { pane } => {
                let right = tab.right.context("tab has no split")?;
                let surface = match pane {
                    Pane::Left => tab.left,
                    Pane::Right => right,
                    Pane::Other if tab.focus == right => tab.left,
                    Pane::Other => right,
                };
                LayoutAction::Focus { surface }
            }
            TabControl::Swap => {
                let right = tab.right.context("tab has no split")?;
                swap_split(self.tab_mut(id)?, right);
                return Ok(true);
            }
        };
        self.apply(action)
    }

    fn activate_tab(&mut self, workspace: WorkspaceId, id: TabId) -> Result<bool> {
        let item = self.workspace_mut(workspace)?;
        ensure!(
            item.tabs.iter().any(|tab| tab.id == id),
            "unknown tab in workspace"
        );
        let changed = item.active_tab.replace(id) != Some(id);
        Ok((self.tree.active.replace(workspace) != Some(workspace)) || changed)
    }
}

fn reordered_index(order: Order, current: usize, count: usize) -> usize {
    match order {
        Order::Up => current.saturating_sub(1),
        Order::Down => (current + 1).min(count - 1),
        Order::Top => 0,
        Order::Bottom => count - 1,
    }
}

fn navigated_index(direction: Navigate, current: Option<usize>, count: usize) -> Result<usize> {
    ensure!(count > 0, "no items to navigate");
    match direction {
        Navigate::Next => Ok(current.map_or(0, |index| (index + 1) % count)),
        Navigate::Previous => Ok(current.map_or(count - 1, |index| (index + count - 1) % count)),
        Navigate::First => Ok(0),
        Navigate::Last => Ok(count - 1),
        Navigate::Index { index } => {
            ensure!(
                (1..=count).contains(&index),
                "no item at position {index}: {count} navigable"
            );
            Ok(index - 1)
        }
    }
}

fn swap_split(tab: &mut Tab, right: SurfaceId) {
    tab.right = Some(tab.left);
    tab.left = right;
}

fn valid_name(value: String) -> Result<String> {
    let name = value.trim();
    ensure!(
        !name.is_empty() && name.len() <= 256 && !name.chars().any(char::is_control),
        "name must contain 1–256 bytes of printable text"
    );
    Ok(name.into())
}
fn place(
    workspace: &mut Workspace,
    surface: SurfaceId,
    name: String,
    automatic_title: bool,
    placement: Placement,
) -> Result<TabId> {
    match placement {
        Placement::Fullscreen => anyhow::bail!("fullscreen requires a tool"),
        Placement::Tab => {
            let id = TabId::new();
            workspace.tabs.push(Tab {
                id,
                name,
                automatic_title,
                context: None,
                left: surface,
                right: None,
                split_axis: SplitAxis::default(),
                split_hidden: false,
                focus: surface,
                ratio: 500,
            });
            Ok(id)
        }
        Placement::Left { tab } | Placement::Right { tab } | Placement::Bottom { tab } => {
            let target = workspace
                .tabs
                .iter_mut()
                .find(|item| item.id == tab)
                .context("split target must be a main tab in this workspace")?;
            ensure!(target.right.is_none(), "tab already has two panes");
            if matches!(placement, Placement::Left { .. }) {
                target.right = Some(target.left);
                target.left = surface;
            } else {
                target.right = Some(surface);
            }
            target.focus = surface;
            target.split_axis = if matches!(placement, Placement::Bottom { .. }) {
                SplitAxis::Horizontal
            } else {
                SplitAxis::Vertical
            };
            target.ratio = 500;
            Ok(tab)
        }
    }
}
fn take_tab(workspace: &mut Workspace, index: usize) -> Tab {
    let removed = workspace.tabs.remove(index);
    if workspace.active_tab == Some(removed.id) {
        workspace.active_tab = workspace
            .tabs
            .get(index)
            .or_else(|| workspace.tabs.last())
            .map(|tab| tab.id);
    }
    removed
}

fn remove(workspace: &mut Workspace, surface: SurfaceId) -> Result<()> {
    if let Some(index) = workspace
        .fullscreen_tools
        .iter()
        .position(|&id| id == surface)
    {
        workspace.fullscreen_tools.remove(index);
        return Ok(());
    }
    let index = workspace
        .tabs
        .iter()
        .position(|tab| tab.surfaces().any(|id| id == surface))
        .context("unknown surface")?;
    let tab = &mut workspace.tabs[index];
    if let Some(right) = tab.right.take() {
        if tab.left == surface {
            tab.left = right;
        }
        tab.focus = tab.left;
        tab.split_axis = SplitAxis::default();
        tab.split_hidden = false;
    } else {
        take_tab(workspace, index);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_workspace_visit_persists_without_overwriting_disclosure() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("layout.json");
        let mut store = Store::open(path.clone()).unwrap();
        let mut model = Model::default();
        let mut create = |name: &str| {
            model
                .create(root.path().to_path_buf(), Some(name.into()))
                .unwrap();
            model.tree.active.unwrap()
        };
        let inactive = create("Inactive");
        let collapsed = create("Collapsed");
        let initial = create("Initial");
        let remember = |workspace| LayoutAction::RememberWorkspaceExpanded { workspace };
        assert!(model.apply(remember(initial)).unwrap());
        assert!(!model.apply(remember(initial)).unwrap());
        assert!(!model.apply(remember(inactive)).unwrap());
        model
            .apply(LayoutAction::SetWorkspaceCollapsed {
                workspace: collapsed,
                collapsed: true,
            })
            .unwrap();
        model
            .apply(LayoutAction::ActivateWorkspace {
                workspace: collapsed,
            })
            .unwrap();
        let selection = model.selection();
        assert!(!model.apply(remember(collapsed)).unwrap());
        store.commit(model).unwrap();
        let reopened = Store::open(path).unwrap().model;
        assert_eq!(reopened.selection(), selection);
        assert_eq!(reopened.workspace(initial).unwrap().collapsed, Some(false));
        assert_eq!(reopened.workspace(collapsed).unwrap().collapsed, Some(true));
        assert_eq!(reopened.workspace(inactive).unwrap().collapsed, None);
    }

    #[test]
    fn adding_a_peer_preserves_the_current_tab_and_its_focused_pane() {
        let root = tempfile::tempdir().unwrap();
        let mut model = Model::default();
        model.create(root.path().to_path_buf(), None).unwrap();
        let workspace = model.tree.active.unwrap();
        let (left, cwd) = model.ensure_main_tab(workspace).unwrap().unwrap();
        let session = SessionId::new();
        model.bind(left, session, cwd.clone()).unwrap();
        let target = model.workspace(workspace).unwrap().active_tab.unwrap();

        model.new_terminal_tab(workspace).unwrap();
        let before = model.selection();
        let peer = model.add_peer(session, &cwd).unwrap();
        assert_eq!(model.selection(), before);
        let tab = model.tab_mut(target).unwrap();
        assert_eq!((tab.focus, tab.right), (left, Some(peer)));
        assert!(model.add_peer(session, &cwd).is_err());
        assert_eq!(model.selection(), before);
        assert_eq!(model.tab_mut(target).unwrap().right, Some(peer));
    }

    #[test]
    fn moving_a_tab_transfers_its_scratch_binding_without_selecting_an_inactive_tab() {
        let root = tempfile::tempdir().unwrap();
        let mut model = Model::default();
        model
            .create(root.path().to_path_buf(), Some("Source".into()))
            .unwrap();
        let source = model.tree.active.unwrap();
        let (surface, cwd) = model.ensure_main_tab(source).unwrap().unwrap();
        let session = SessionId::new();
        model.bind(surface, session, cwd.clone()).unwrap();
        let tab = model.workspace(source).unwrap().active_tab.unwrap();
        let old_key = AuxiliaryKey::TabScratch {
            workspace: source,
            tab,
        };
        let scratch = model.add_auxiliary(old_key, cwd.clone()).unwrap();
        let scratch_id = SessionId::new();
        model.bind(scratch, scratch_id, cwd).unwrap();

        model
            .create(root.path().to_path_buf(), Some("Destination".into()))
            .unwrap();
        let destination = model.tree.active.unwrap();
        model.ensure_main_tab(destination).unwrap().unwrap();
        let original_selection = model.selection();
        assert!(
            model
                .apply(LayoutAction::MoveSessionTabs {
                    sessions: vec![session],
                    destination: TabMove::Workspace { id: destination },
                })
                .unwrap()
        );
        assert_eq!(model.selection(), original_selection);
        assert!(model.workspace(source).unwrap().tabs.is_empty());
        assert_eq!(model.tree.auxiliary(old_key), None);
        let new_key = AuxiliaryKey::TabScratch {
            workspace: destination,
            tab,
        };
        assert_eq!(model.tree.auxiliary(new_key), Some(scratch));
        assert_eq!(model.restore(scratch).unwrap().1, Some(scratch_id));
        assert_eq!(model.restore(surface).unwrap().1, Some(session));
    }

    #[test]
    fn bottom_launch_and_axis_changes_preserve_hidden_pane_bindings() {
        let root = tempfile::tempdir().unwrap();
        let mut model = Model::default();
        model.create(root.path().to_path_buf(), None).unwrap();
        let workspace = model.tree.active.unwrap();
        let (top, cwd) = model.ensure_main_tab(workspace).unwrap().unwrap();
        let first = SessionId::new();
        model.bind(top, first, cwd.clone()).unwrap();
        let tab = model.workspace(workspace).unwrap().active_tab.unwrap();
        assert!(
            model
                .apply(LayoutAction::SetSplitAxis {
                    tab,
                    axis: SplitAxis::Horizontal
                })
                .is_err()
        );
        let launch = Launch {
            workspace,
            placement: Placement::Bottom { tab },
            cwd: None,
            name: None,
            program: None,
            args: vec![],
        };
        let (bottom, target) = model.add(&launch, cwd.clone(), false).unwrap();
        assert_eq!(tab, target);
        let second = SessionId::new();
        model.bind(bottom, second, cwd).unwrap();
        assert_eq!(
            model.tab_mut(tab).unwrap().split_axis,
            SplitAxis::Horizontal
        );
        model
            .apply(LayoutAction::Resize { tab, ratio: 375 })
            .unwrap();
        model.apply(LayoutAction::ToggleSplit { tab }).unwrap();
        for axis in [SplitAxis::Vertical, SplitAxis::Horizontal] {
            assert!(
                model
                    .apply(LayoutAction::SetSplitAxis { tab, axis })
                    .unwrap()
            );
            let item = model.tab_mut(tab).unwrap();
            assert_eq!(item.split_axis, axis);
            assert_eq!((item.left, item.right), (top, Some(bottom)));
            assert_eq!(
                (item.focus, item.ratio, item.split_hidden),
                (bottom, 375, true)
            );
            assert_eq!(model.restore(top).unwrap().1, Some(first));
            assert_eq!(model.restore(bottom).unwrap().1, Some(second));
        }
    }

    #[test]
    fn closing_a_split_rechecks_its_role_after_a_swap() {
        let root = tempfile::tempdir().unwrap();
        let mut model = Model::default();
        model.create(root.path().to_path_buf(), None).unwrap();
        let workspace = model.tree.active.unwrap();
        let (left, cwd) = model.ensure_main_tab(workspace).unwrap().unwrap();
        let left_id = SessionId::new();
        model.bind(left, left_id, cwd).unwrap();

        let SplitChange::Launch {
            surface: right,
            cwd,
        } = model
            .configure_split(Some(left_id), SplitMode::On, Some(SplitAxis::Horizontal))
            .unwrap()
        else {
            panic!("expected a second pane");
        };
        let right_id = SessionId::new();
        model.bind(right, right_id, cwd).unwrap();
        model
            .configure_split(Some(left_id), SplitMode::Off, None)
            .unwrap();

        let layout = model.projection(None).unwrap();
        let tab = layout
            .tree
            .active_workspace()
            .unwrap()
            .visible_tab()
            .unwrap();
        assert_eq!(tab.visible_surfaces().collect::<Vec<_>>(), [right]);
        let close = layout.close_target(workspace, tab.id, Some(right)).unwrap();
        assert!(model.check_split_close(&close).is_ok());

        model
            .apply(LayoutAction::ControlTab {
                session: Some(left_id),
                operation: TabControl::Swap,
            })
            .unwrap();
        assert!(model.check_split_close(&close).is_err());
        let layout = model.projection(None).unwrap();
        let tab = layout
            .tree
            .active_workspace()
            .unwrap()
            .visible_tab()
            .unwrap();
        assert_eq!(tab.visible_surfaces().collect::<Vec<_>>(), [right]);
        assert_eq!(tab.split_axis, SplitAxis::Horizontal);
        assert!(tab.split_hidden);
    }

    #[test]
    fn renaming_an_inactive_workspace_preserves_the_root_and_selection() {
        let mut model = Model::default();
        let root = tempfile::tempdir().unwrap();
        let path = root.path().to_path_buf();
        model.create(path.clone(), Some("First".into())).unwrap();
        let first = model.tree.active.unwrap();
        model.create(path.clone(), Some("Second".into())).unwrap();
        let selected = model.tree.active;
        let rename = |name: &str| LayoutAction::RenameWorkspace {
            workspace: first,
            name: name.into(),
        };
        assert_eq!(model.layout_target(&rename("Build")).workspace, Some(first));
        assert!(model.apply(rename("  Build  ")).unwrap());
        assert!(!model.apply(rename("Build")).unwrap());
        assert!(model.apply(rename("  ")).is_err());
        assert!(model.apply(rename("a\nb")).is_err());
        let item = model.workspace(first).unwrap();
        assert_eq!(item.root, path.canonicalize().unwrap());
        assert_eq!(item.name, "Build");
        assert_eq!(model.tree.active, selected);
        model
            .apply(LayoutAction::CloseWorkspace { workspace: first })
            .unwrap();
        assert!(model.apply(rename("Missing")).is_err());
        assert_eq!(model.tree.active_workspace().unwrap().name, "Second");
    }

    #[test]
    fn explicit_terminal_name_stops_following_the_shell() {
        let mut model = Model::default();
        let root = tempfile::tempdir().unwrap();
        let path = root.path().to_path_buf();
        model
            .apply(LayoutAction::EnsureWorkspace { root: path.clone() })
            .unwrap();
        let mut launch = Launch {
            cwd: None,
            workspace: model.tree.active.unwrap(),
            placement: Placement::Tab,
            name: None,
            program: None,
            args: vec![],
        };
        model.add(&launch, path.clone(), false).unwrap();
        let tab = &model.tree.workspaces[0].tabs[0];
        assert!(tab.automatic_title);
        let rename = LayoutAction::RenameTab {
            tab: tab.id,
            name: "Terminal".into(),
        };
        assert!(model.apply(rename.clone()).unwrap());
        assert!(!model.apply(rename).unwrap());
        launch.name = Some("Terminal".into());
        model.add(&launch, path, false).unwrap();
        assert!(
            model.tree.workspaces[0]
                .tabs
                .iter()
                .all(|tab| !tab.automatic_title)
        );
        let tab = model.tree.workspaces[0].tabs[0].id;
        let follow = LayoutAction::UseTerminalTitle { tab };
        assert!(model.apply(follow.clone()).unwrap());
        assert!(!model.apply(follow).unwrap());
        assert!(model.tree.workspaces[0].tabs[0].automatic_title);
        assert!(!model.tree.workspaces[0].tabs[1].automatic_title);
    }
}
