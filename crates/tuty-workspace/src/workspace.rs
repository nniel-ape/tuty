//! Authoritative placement and restorable metadata. Live session IDs stay in memory.
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::File,
    io,
    path::{Path, PathBuf},
};
use tuty_protocol::{
    CloseTarget, EventTarget, Extension, Launch, Layout, LayoutAction, Placement, SessionId,
    SurfaceId, SurfaceInfo, Tab, TabId, Tree, Workspace, WorkspaceId,
};

#[derive(Clone, Default, Deserialize, Serialize)]
pub(super) struct Model {
    tree: Tree,
    surfaces: BTreeMap<SurfaceId, Surface>,
    #[serde(default)]
    pending_close: Vec<SessionId>,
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
        if changed {
            self.commit(next)?;
        }
        Ok(())
    }

    pub fn checkpoint_directories(
        &mut self,
        directories: impl IntoIterator<Item = (SurfaceId, SessionId, PathBuf)>,
    ) -> Result<Vec<EventTarget>> {
        let changes: Vec<_> = directories
            .into_iter()
            .filter(|(id, session, directory)| {
                self.model.surfaces.get(id).is_some_and(|surface| {
                    surface.session == Some(*session) && surface.directory != *directory
                })
            })
            .collect();
        if changes.is_empty() {
            return Ok(Vec::new());
        }
        let mut next = self.model.clone();
        let mut targets = Vec::with_capacity(changes.len());
        for (id, session, directory) in changes {
            next.surfaces
                .get_mut(&id)
                .expect("checkpointed surface exists")
                .directory = directory;
            targets.push(EventTarget {
                workspace: Some(next.owner(id)?),
                surface: Some(id),
                session: Some(session),
            });
        }
        self.commit(next)?;
        Ok(targets)
    }

    pub fn commit(&mut self, mut next: Model) -> Result<()> {
        next.tree.revision = self.model.tree.revision + 1;
        let mut file = tempfile::NamedTempFile::new_in(
            self.path.parent().context("missing layout directory")?,
        )?;
        serde_json::to_writer(file.as_file_mut(), &next)?;
        file.as_file().sync_all()?;
        file.persist(&self.path).context("save workspace layout")?;
        self.model = next;
        Ok(())
    }
}

impl Model {
    pub fn queue_close(&mut self, ids: impl IntoIterator<Item = SessionId>) {
        self.pending_close.extend(ids);
    }

    pub fn layout_target(&self, action: &LayoutAction) -> EventTarget {
        match *action {
            LayoutAction::OpenExtension { workspace, .. }
            | LayoutAction::ActivateWorkspace { workspace }
            | LayoutAction::RenameWorkspace { workspace, .. }
            | LayoutAction::CloseWorkspace { workspace }
            | LayoutAction::Overlay { workspace, .. }
            | LayoutAction::ActivateTab { workspace, .. }
            | LayoutAction::MoveTab { workspace, .. }
            | LayoutAction::CloseTab { workspace, .. } => EventTarget {
                workspace: Some(workspace),
                ..Default::default()
            },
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

    pub fn owner(&self, surface: SurfaceId) -> Result<WorkspaceId> {
        self.locate(surface).map(|(workspace, _)| workspace)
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

    pub fn close_action(&self, target: &CloseTarget) -> Result<LayoutAction> {
        let workspace = self
            .tree
            .workspace(target.workspace)
            .context("workspace closed")?;
        let tabs = if target.overlay {
            &workspace.overlay
        } else {
            &workspace.tabs
        };
        let tab = tabs
            .iter()
            .find(|row| row.id == target.tab)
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
                tab: target.tab,
            },
        })
    }

    pub fn projection(&self, revision: Option<u64>) -> Option<Layout> {
        (revision != Some(self.tree.revision)).then(|| Layout {
            tree: self.tree.clone(),
            activity: Default::default(),
            activity_revision: 0,
            surfaces: self
                .surfaces
                .iter()
                .map(|(&id, surface)| SurfaceInfo {
                    id,
                    directory: surface.directory.clone(),
                    extension: surface.extension.clone(),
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
                    item.tabs.is_empty() && item.overlay.is_empty(),
                    "close the workspace's surfaces first"
                );
                self.tree.workspaces.retain(|item| item.id != workspace);
                if self.tree.active == Some(workspace) {
                    self.tree.active = self.tree.workspaces.last().map(|item| item.id);
                }
            }
            LayoutAction::ActivateWorkspace { workspace } => {
                self.workspace(workspace)?;
                return Ok(self.tree.active.replace(workspace) != Some(workspace));
            }
            LayoutAction::ActivateTab { workspace, tab } => {
                return self.activate_tab(workspace, tab);
            }
            LayoutAction::Focus { surface } => {
                let (workspace, tab) = self.locate(surface)?;
                let was_activated = self.activate_tab(workspace, tab)?;
                let tab = self.tab_mut(tab)?;
                let changed = tab.focus != surface;
                tab.focus = surface;
                return Ok(changed || was_activated);
            }
            LayoutAction::Overlay { workspace, visible } => {
                let item = self.workspace_mut(workspace)?;
                let desired = visible.unwrap_or(!item.overlay_visible);
                if desired == item.overlay_visible || (desired && item.overlay_tab.is_none()) {
                    return Ok(false);
                }
                item.overlay_visible = desired;
            }
            LayoutAction::Move { surface, placement } => {
                let (workspace, source) = self.locate(surface)?;
                let extension = self
                    .surfaces
                    .get(&surface)
                    .and_then(|s| s.extension.clone());
                let item = self.workspace_mut(workspace)?;
                let tab = item
                    .tabs()
                    .find(|tab| tab.id == source)
                    .context("unknown source tab")?;
                let (name, automatic_title) = match extension {
                    Some(extension) if tab.right.is_some() => (extension.title, true),
                    _ => (tab.name.clone(), tab.automatic_title),
                };
                if let Placement::Left { tab } | Placement::Right { tab } = placement
                    && tab == source
                {
                    let tab = self.tab_mut(source)?;
                    if let Some(right) = tab.right
                        && ((matches!(placement, Placement::Left { .. }) && right == surface)
                            || (matches!(placement, Placement::Right { .. })
                                && tab.left == surface))
                    {
                        tab.right = Some(tab.left);
                        tab.left = right;
                        return Ok(true);
                    }
                    return Ok(false);
                }
                remove(item, surface)?;
                let tab = place(item, surface, name, automatic_title, placement)?;
                self.activate_tab(workspace, tab)?;
            }
            LayoutAction::MoveTab {
                workspace,
                tab,
                from_overlay,
                to_overlay,
                anchor,
                after,
            } => {
                let item = self.workspace_mut(workspace)?;
                let position = |tabs: &[Tab], id| {
                    tabs.iter()
                        .position(|tab| tab.id == id)
                        .context("tab is no longer in this list")
                };
                let source = if from_overlay {
                    &item.overlay
                } else {
                    &item.tabs
                };
                let index = position(source, tab)?;
                if anchor == Some(tab) && from_overlay == to_overlay {
                    return Ok(false);
                }
                let destination = if to_overlay {
                    &item.overlay
                } else {
                    &item.tabs
                };
                let mut insertion = match anchor {
                    Some(anchor) => position(destination, anchor)? + usize::from(after),
                    None => destination.len(),
                };
                if from_overlay == to_overlay {
                    insertion -= usize::from(index < insertion);
                    if insertion == index {
                        return Ok(false);
                    }
                    let (tabs, _) = tab_list(item, from_overlay);
                    let moved = tabs.remove(index);
                    tabs.insert(insertion, moved);
                } else {
                    let moved = take_tab(item, from_overlay, index);
                    let (tabs, _) = tab_list(item, to_overlay);
                    tabs.insert(insertion, moved);
                    self.activate_tab(workspace, tab)?;
                }
            }
            LayoutAction::CloseTab { workspace, tab } => {
                let item = self.workspace_mut(workspace)?;
                let (overlay, index) = [(&item.tabs, false), (&item.overlay, true)]
                    .into_iter()
                    .find_map(|(tabs, overlay)| {
                        tabs.iter()
                            .position(|entry| entry.id == tab)
                            .map(|index| (overlay, index))
                    })
                    .context("unknown tab in workspace")?;
                let tab = take_tab(item, overlay, index);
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
                let (workspace, _) = self.locate(surface)?;
                remove(self.workspace_mut(workspace)?, surface)?;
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
            overlay: Vec::new(),
            active_tab: None,
            overlay_tab: None,
            overlay_visible: false,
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
        let existing = project.tabs().flat_map(Tab::surfaces).find(|id| {
            self.surfaces
                .get(id)
                .and_then(|s| s.extension.as_ref())
                .is_some_and(|e| e.key == extension.key)
        });
        if let Some(surface) = existing {
            return self.apply(LayoutAction::Focus { surface });
        }
        ensure!(self.surfaces.len() < 512, "surface limit reached");
        let directory = project.root.clone();
        let surface = SurfaceId::new();
        let tab = place(
            self.workspace_mut(workspace)?,
            surface,
            valid_name(extension.title.clone())?,
            true,
            Placement::Overlay,
        )?;
        self.surfaces.insert(
            surface,
            Surface {
                directory,
                extension: Some(extension),
                session: None,
            },
        );
        self.activate_tab(workspace, tab)?;
        Ok(true)
    }

    pub fn add(&mut self, launch: &Launch, directory: PathBuf) -> Result<SurfaceId> {
        ensure!(self.surfaces.len() < 512, "surface limit reached");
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
        self.activate_tab(launch.workspace, tab)?;
        Ok(surface)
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
        if !item.tabs.is_empty() || !item.overlay.is_empty() {
            return Ok(None);
        }
        let cwd = item.root.clone();
        let surface = self.add(
            &Launch {
                cwd: None,
                workspace,
                placement: Placement::Tab,
                name: None,
                program: None,
                args: Vec::new(),
            },
            cwd.clone(),
        )?;
        Ok(Some((surface, cwd)))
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
            .flat_map(|workspace| workspace.tabs.iter_mut().chain(&mut workspace.overlay))
            .find(|tab| tab.id == id)
            .context("unknown tab")
    }
    fn locate(&self, surface: SurfaceId) -> Result<(WorkspaceId, TabId)> {
        self.tree
            .workspaces
            .iter()
            .find_map(|workspace| {
                workspace
                    .tabs()
                    .find(|tab| tab.surfaces().any(|id| id == surface))
                    .map(|tab| (workspace.id, tab.id))
            })
            .context("unknown surface")
    }
    fn activate_tab(&mut self, workspace: WorkspaceId, id: TabId) -> Result<bool> {
        let item = self.workspace_mut(workspace)?;
        let visible = item.overlay.iter().any(|tab| tab.id == id);
        let active = if visible {
            &mut item.overlay_tab
        } else {
            ensure!(
                item.tabs.iter().any(|tab| tab.id == id),
                "unknown tab in workspace"
            );
            &mut item.active_tab
        };
        let changed = active.replace(id) != Some(id) || item.overlay_visible != visible;
        item.overlay_visible = visible;
        Ok((self.tree.active.replace(workspace) != Some(workspace)) || changed)
    }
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
        Placement::Tab | Placement::Overlay => {
            let id = TabId::new();
            let tabs = if matches!(placement, Placement::Overlay) {
                &mut workspace.overlay
            } else {
                &mut workspace.tabs
            };
            tabs.push(Tab {
                id,
                name,
                automatic_title,
                left: surface,
                right: None,
                focus: surface,
                ratio: 500,
            });
            Ok(id)
        }
        Placement::Left { tab } | Placement::Right { tab } => {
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
            target.ratio = 500;
            Ok(tab)
        }
    }
}
fn tab_list(workspace: &mut Workspace, overlay: bool) -> (&mut Vec<Tab>, &mut Option<TabId>) {
    if overlay {
        (&mut workspace.overlay, &mut workspace.overlay_tab)
    } else {
        (&mut workspace.tabs, &mut workspace.active_tab)
    }
}

fn take_tab(workspace: &mut Workspace, overlay: bool, index: usize) -> Tab {
    let (tabs, active) = tab_list(workspace, overlay);
    let removed = tabs.remove(index);
    if *active == Some(removed.id) {
        *active = tabs.get(index).or_else(|| tabs.last()).map(|tab| tab.id);
    }
    if overlay && active.is_none() {
        workspace.overlay_visible = false;
    }
    removed
}

fn remove(workspace: &mut Workspace, surface: SurfaceId) -> Result<()> {
    for overlay in [false, true] {
        let (tabs, _) = tab_list(workspace, overlay);
        let Some(index) = tabs
            .iter()
            .position(|tab| tab.surfaces().any(|id| id == surface))
        else {
            continue;
        };
        let tab = &mut tabs[index];
        if let Some(right) = tab.right.take() {
            if tab.left == surface {
                tab.left = right;
            }
            tab.focus = tab.left;
        } else {
            take_tab(workspace, overlay, index);
        }
        return Ok(());
    }
    bail!("unknown surface")
}

#[cfg(test)]
mod tests {
    use super::*;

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
        model.add(&launch, path.clone()).unwrap();
        let tab = &model.tree.workspaces[0].tabs[0];
        assert!(tab.automatic_title);
        let rename = LayoutAction::RenameTab {
            tab: tab.id,
            name: "Terminal".into(),
        };
        assert!(model.apply(rename.clone()).unwrap());
        assert!(!model.apply(rename).unwrap());
        launch.name = Some("Terminal".into());
        model.add(&launch, path).unwrap();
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
