//! A Layout is a window presentation. Only the workspace service owns placements.
mod picker;
pub(super) use picker::Picker;
mod render;

use super::{Origin, WorkspaceView};
use crate::runtime_file::{self, Writer};
use gpui_kit::*;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use tuty_protocol::{Layout, SessionId, SplitAxis, SurfaceId, Tab, Workspace};

const MAX_SLOTS: usize = 4;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(super) struct Id(pub u64);

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(super) struct Source {
    pub surface: SurfaceId,
    pub session: SessionId,
}

impl Source {
    // Look up placement on demand. A moved pane is still ours, a new shell is not.
    pub fn resolve(self, layout: &Layout) -> Option<(&Workspace, &Tab)> {
        let info = layout.surface(self.surface)?;
        if info.session != Some(self.session) || info.extension.is_some() {
            return None;
        }
        layout.tree.workspaces.iter().find_map(|w| {
            w.tabs()
                .find(|t| t.surfaces().any(|id| id == self.surface))
                .map(|t| (w, t))
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
enum Node {
    Slot(Source),
    Split {
        axis: SplitAxis,
        ratio: u16,
        children: Box<[Node; 2]>,
    },
}

impl Node {
    fn sources(&self, out: &mut Vec<Source>) {
        match self {
            Self::Slot(s) => out.push(*s),
            Self::Split { children, .. } => {
                for child in children.iter() {
                    child.sources(out)
                }
            }
        }
    }

    fn slot(&mut self, source: Source) -> Option<&mut Self> {
        match self {
            Self::Slot(s) if *s == source => Some(self),
            Self::Slot(_) => None,
            Self::Split { children, .. } => {
                children.iter_mut().find_map(|child| child.slot(source))
            }
        }
    }

    fn without(self, source: Source) -> Option<Self> {
        match self {
            Self::Slot(s) => (s != source).then_some(Self::Slot(s)),
            Self::Split {
                axis,
                ratio,
                children,
            } => {
                let [a, b] = *children;
                match (a.without(source), b.without(source)) {
                    (Some(a), Some(b)) => Some(Self::Split {
                        axis,
                        ratio,
                        children: Box::new([a, b]),
                    }),
                    (a, b) => a.or(b),
                }
            }
        }
    }

    // Heap indices identify dividers for the duration of a drag only.
    fn resize(&mut self, index: usize, target: usize, next: u16) {
        if let Self::Split {
            children, ratio, ..
        } = self
        {
            if index == target {
                *ratio = next
            } else {
                children[0].resize(index * 2, target, next);
                children[1].resize(index * 2 + 1, target, next);
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Placement {
    First,
    Replace(Source),
    Add(Source, SplitAxis),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Scene {
    pub id: Id,
    pub name: String,
    root: Option<Node>,
    pub focus: Option<Source>,
}

impl Scene {
    pub fn sources(&self) -> Vec<Source> {
        let mut sources = Vec::new();
        if let Some(root) = &self.root {
            root.sources(&mut sources)
        }
        sources
    }
    fn valid(&self) -> bool {
        let sources = self.sources();
        let mut sessions = std::collections::HashSet::new();
        let mut surfaces = std::collections::HashSet::new();
        !self.name.trim().is_empty()
            && sources.len() <= MAX_SLOTS
            && sources
                .iter()
                .all(|s| sessions.insert(s.session) && surfaces.insert(s.surface))
            && self
                .focus
                .map_or(sources.is_empty(), |s| sources.contains(&s))
    }
    fn accepts(&self, placement: Placement, new: Source) -> bool {
        self.sources().iter().all(|s| {
            s.session != new.session
                && (s.surface != new.surface
                    || matches!(placement,Placement::Replace(old) if *s==old))
        })
    }
    fn place(&mut self, placement: Placement, new: Source) -> bool {
        let sources = self.sources();
        if !self.accepts(placement, new) {
            return false;
        }
        match placement {
            Placement::First if self.root.is_none() => self.root = Some(Node::Slot(new)),
            Placement::Replace(old) | Placement::Add(old, _) => {
                let Some(slot) = self.root.as_mut().and_then(|root| root.slot(old)) else {
                    return false;
                };
                if let Placement::Add(_, axis) = placement {
                    if sources.len() >= MAX_SLOTS {
                        return false;
                    }
                    *slot = Node::Split {
                        axis,
                        ratio: 500,
                        children: Box::new([Node::Slot(old), Node::Slot(new)]),
                    };
                } else {
                    *slot = Node::Slot(new)
                }
            }
            _ => return false,
        }
        self.focus = Some(new);
        true
    }
    fn remove(&mut self, source: Source) {
        self.root = self.root.take().and_then(|node| node.without(source));
        if self.focus == Some(source) {
            self.focus = self.sources().first().copied()
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Scenes {
    pub tuty_layouts: Vec<Scene>,
    pub active: Option<Id>,
    next: u64,
}

impl Scenes {
    pub fn get(&self, id: Id) -> Option<&Scene> {
        self.tuty_layouts.iter().find(|scene| scene.id == id)
    }
    pub fn current(&self) -> Option<&Scene> {
        self.get(self.active?)
    }
    fn current_mut(&mut self) -> Option<&mut Scene> {
        let id = self.active?;
        self.tuty_layouts.iter_mut().find(|s| s.id == id)
    }
    fn valid(&self) -> bool {
        self.active.is_none_or(|id| self.get(id).is_some())
            && self.tuty_layouts.iter().enumerate().all(|(i, s)| {
                s.valid() && !self.tuty_layouts[..i].iter().any(|other| other.id == s.id)
            })
    }
    fn create(&mut self) -> Id {
        while self.get(Id(self.next)).is_some() {
            self.next = self.next.wrapping_add(1)
        }
        let id = Id(self.next);
        self.next = self.next.wrapping_add(1);
        let mut number = 1;
        let name = loop {
            let name = format!("Layout {number}");
            if !self.tuty_layouts.iter().any(|s| s.name == name) {
                break name;
            }
            number += 1;
        };
        self.tuty_layouts.insert(
            0,
            Scene {
                id,
                name,
                root: None,
                focus: None,
            },
        );
        id
    }
    pub fn restore(cx: &App) -> Self {
        cx.try_global::<Store>()
            .map(|s| s.latest.clone())
            .unwrap_or_default()
    }
    pub fn save(&self, cx: &mut App) {
        if cx.has_global::<Store>() {
            let store = cx.global_mut::<Store>();
            store.latest = self.clone();
            if let Some(writer) = &mut store.writer {
                writer.write(self.clone())
            }
        }
    }
}

// One workspace window per runtime. Keep its latest state across window
// destruction, even if a background write is still pending on reopen.
#[derive(Default)]
pub(crate) struct Store {
    latest: Scenes,
    path: Option<PathBuf>,
    writer: Option<Writer<Scenes>>,
    unreadable: bool,
}
impl Global for Store {}

impl Store {
    pub(super) fn showing_layout(&self) -> bool {
        self.latest.active.is_some()
    }
    pub(crate) fn load(socket: &Path) -> Self {
        let Some(path) = runtime_file::path_for(socket, "layouts.json") else {
            return Self::default();
        };
        let latest = match runtime_file::read::<Scenes>(&path) {
            Ok(None) => Scenes::default(),
            Ok(Some(s)) if s.valid() => s,
            _ => {
                return Self {
                    unreadable: true,
                    ..Self::default()
                };
            }
        };
        Self {
            latest,
            path: Some(path),
            writer: None,
            unreadable: false,
        }
    }
    pub(crate) fn install(mut self, cx: &mut App) {
        self.writer = self.path.take().map(|p| Writer::new(p, cx));
        cx.set_global(self);
        cx.on_app_quit(|cx| drain(cx)).detach();
    }

    pub(super) fn warning(cx: &App) -> Option<&'static str> {
        let store = cx.try_global::<Self>()?;
        match &store.writer {
            Some(writer) if writer.failed() => Some(
                "Could not save Layouts. Changes are only in memory. The next edit will retry.",
            ),
            None if store.unreadable => Some(
                "Could not load layouts.json. Layout changes will stay in memory to protect the existing file.",
            ),
            None if !store.latest.tuty_layouts.is_empty() => {
                Some("Layouts storage is unavailable. Changes are only in memory.")
            }
            _ => None,
        }
    }
}
pub(crate) fn drain(cx: &App) -> impl Future<Output = ()> + use<> {
    Writer::drain(cx.try_global::<Store>().and_then(|s| s.writer.as_ref()))
}

impl WorkspaceView {
    pub(super) fn take_project_navigation(
        &mut self,
        update: Option<&Layout>,
    ) -> Option<tuty_protocol::EventTarget> {
        let rx = self.project_navigation.as_mut()?;
        if self.scenes.active.is_none()
            || self.navigation.is_some()
            || self.picker.is_some()
            || self.rename.is_some()
            || self.switcher.is_some()
            || self.palette.is_some()
            || !rx.has_changed().unwrap_or(false)
        {
            return None;
        }
        let layout = update.or(self.layout.as_ref())?;
        let nav = (*rx.borrow_and_update())?;
        // An older request may only finish after the user reenters
        // a Layout. Compare the start of the operation with the local choice.
        if nav.requested_at <= self.scene_selected_at {
            return None;
        }
        if nav.revision > layout.tree.revision {
            rx.mark_changed();
            return None;
        }
        let target = nav.target;
        let active = layout.tree.active_workspace()?;
        (target.workspace == Some(active.id)
            && target.surface == active.focused()
            && target.session == target.surface.and_then(|s| layout.surface(s)?.session))
        .then_some(target)
    }
    pub(super) fn create_scene(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.scenes.create();
        self.open_scene(id, window, cx);
        self.start_rename(Origin::scene(id), window, cx);
    }
    pub(super) fn open_scene(&mut self, id: Id, window: &mut Window, cx: &mut Context<Self>) {
        if self.navigation.is_some() || self.scenes.get(id).is_none() {
            return;
        }
        self.dismiss_dashboard(cx);
        if self.scenes.active.is_none() {
            self.send(super::Command::PresentProject(false), cx)
        }
        self.scenes.active = Some(id);
        self.zoomed = None;
        self.tab_selection.clear();
        self.refresh_scene(window, cx);
    }
    pub(super) fn close_scene(&mut self, id: Id, window: &mut Window, cx: &mut Context<Self>) {
        self.scenes.tuty_layouts.retain(|s| s.id != id);
        if self.scenes.active == Some(id) {
            self.scenes.active = None;
            self.send(super::Command::PresentProject(true), cx);
        }
        self.refresh_scene(window, cx);
    }
    pub(super) fn resize_scene(&mut self, index: usize, ratio: u16, cx: &mut App) {
        if let Some(root) = self
            .scenes
            .current_mut()
            .and_then(|scene| scene.root.as_mut())
        {
            root.resize(1, index, ratio);
            self.scenes.save(cx);
        }
    }
    pub(super) fn focus_slot(&mut self, source: Source, cx: &mut Context<Self>) {
        if let Some(scene) = self.scenes.current_mut()
            && scene.sources().contains(&source)
            && scene.focus != Some(source)
        {
            scene.focus = Some(source);
            self.scene_selected_at = std::time::Instant::now();
            self.bar.popover = None;
            self.scenes.save(cx);
            self.sync_contributions(cx);
            self.clear_agent(source.session, crate::settings::agents::Clear::Visit, cx);
            cx.notify();
        }
    }
    fn refresh_scene(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.scene_selected_at = std::time::Instant::now();
        self.pending_fold = None;
        self.drag = None;
        self.bar.popover = None;
        self.scenes.save(cx);
        if let Some(layout) = self.layout.take() {
            self.update_extensions(&layout, &[], window, cx);
            self.sync_scratch(&layout, window, cx);
            self.sync_panes(&layout, window, cx);
            self.switch_history.observe(&layout.tree, &self.scenes);
            self.layout = Some(layout);
        }
        self.sync_contributions(cx);
        self.reveal_active();
        self.restore_focus(window, cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Node, Placement, Scenes, SessionId, Source, SplitAxis, Store, SurfaceId, runtime_file,
    };
    fn source() -> Source {
        Source {
            surface: SurfaceId::new(),
            session: SessionId::new(),
        }
    }

    #[test]
    fn slot_edits_keep_identity_and_bound_the_tree() {
        let mut scenes = Scenes::default();
        scenes.active = Some(scenes.create());
        let scene = scenes.current_mut().unwrap();
        let [a, b, c, d, e] = std::array::from_fn(|_| source());
        assert!(scene.place(Placement::First, a));
        assert!(scene.place(Placement::Add(a, SplitAxis::Vertical), b));
        assert!(!scene.place(Placement::Add(a, SplitAxis::Horizontal), b));
        assert!(scene.place(Placement::Add(b, SplitAxis::Horizontal), c));
        assert!(scene.place(Placement::Add(a, SplitAxis::Horizontal), d));
        assert_eq!(scene.sources(), [a, d, b, c]);
        assert!(!scene.place(Placement::Add(c, SplitAxis::Vertical), e));
        assert!(!scene.place(Placement::Replace(e), source()));
        assert!(!scene.place(Placement::Replace(d), b));
        let replacement = Source {
            surface: b.surface,
            session: SessionId::new(),
        };
        assert!(!scene.place(Placement::Replace(d), replacement));
        assert_eq!(scene.focus, Some(d));
        assert!(scene.place(Placement::Replace(b), replacement));
        scene.remove(b);
        assert_eq!(scene.focus, Some(replacement));
        assert_eq!(scene.sources(), [a, d, replacement, c]);
        for item in [a, c, replacement, d] {
            scene.remove(item);
            assert!(scene.valid());
        }
        assert!(scene.root.is_none());
        assert!(scene.focus.is_none());
        assert!(scene.place(Placement::First, e));
    }

    #[test]
    fn layouts_round_trip_without_terminal_contents() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("control.sock");
        let mut scenes = Scenes::default();
        let first = scenes.create();
        scenes.active = Some(first);
        let shared = source();
        let scene = scenes.current_mut().unwrap();
        scene.name = "Release".into();
        assert!(scene.place(Placement::First, shared));
        let other = source();
        assert!(scene.place(Placement::Add(shared, SplitAxis::Vertical), other));
        scene.root.as_mut().unwrap().resize(1, 1, 310);
        let second = scenes.create();
        scenes.active = Some(second);
        assert!(
            scenes
                .current_mut()
                .unwrap()
                .place(Placement::First, shared)
        );
        let path = dir.path().join("layouts.json");
        runtime_file::save(&path, &scenes).unwrap();
        let restored = Store::load(&socket).latest;
        assert_eq!(restored.current().unwrap().id, second);
        assert_eq!(restored.current().unwrap().focus, Some(shared));
        let first_scene = restored.get(first).unwrap();
        assert_eq!(first_scene.name, "Release");
        assert_eq!(first_scene.focus, Some(other));
        assert!(matches!(
            first_scene.root,
            Some(Node::Split { ratio: 310, .. })
        ));
        assert_eq!(restored.tuty_layouts[0].id, second);
        assert_eq!(restored.tuty_layouts[1].id, first);
        let mut invalid = restored;
        invalid.current_mut().unwrap().focus = Some(other);
        runtime_file::save(&path, &invalid).unwrap();
        assert!(Store::load(&socket).latest.tuty_layouts.is_empty());
    }
}
