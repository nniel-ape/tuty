//! Window-local sidebar selection. Keep the bindings the user actually saw,
//! including both sides of a split, until the operation completes.
use super::{TabDrag, WorkspaceView};
use gpui_kit::*;
use tuty_protocol::{CloseTarget, TabId};

#[derive(Default)]
pub(super) struct TabSelection {
    anchor: Option<CloseTarget>,
    tabs: Vec<CloseTarget>,
    // Commit ordinary clicks on release so reordering never drops the selection.
    plain_press: bool,
    pressed_row: Option<CloseTarget>,
}

impl TabSelection {
    pub fn contains(&self, id: TabId) -> bool {
        self.tabs.iter().any(|target| target.tab == Some(id))
    }

    pub fn group(&self, member: TabId) -> Option<&[CloseTarget]> {
        (self.tabs.len() > 1 && self.contains(member)).then_some(&self.tabs)
    }

    pub fn begin_press(&mut self, plain: bool) {
        self.plain_press = plain;
        self.pressed_row = None;
    }

    pub fn release(&mut self, dragging: bool) -> bool {
        if !std::mem::take(&mut self.plain_press) || dragging {
            return false;
        }
        let row = self.pressed_row.take();
        let changed = self.clear();
        self.anchor = row;
        changed
    }

    pub fn clear(&mut self) -> bool {
        self.begin_press(false);
        self.anchor = None;
        let changed = !self.tabs.is_empty();
        self.tabs.clear();
        changed
    }

    fn select(&mut self, clicked: CloseTarget, range: Option<Vec<CloseTarget>>) {
        if let Some(range) = range {
            for target in range {
                if !self.tabs.contains(&target) {
                    self.tabs.push(target);
                }
            }
        } else if let Some(i) = self.tabs.iter().position(|t| t == &clicked) {
            self.tabs.remove(i);
            if self.anchor.as_ref() == Some(&clicked) {
                self.anchor = self.tabs.last().cloned();
            }
            return;
        } else {
            self.tabs.push(clicked.clone());
        }
        self.anchor = Some(clicked);
    }
}

impl WorkspaceView {
    pub(super) fn reconcile_selection(&mut self) {
        let mut selection = std::mem::take(&mut self.tab_selection);
        let visible = |target: &CloseTarget| {
            self.layout.as_ref().is_some_and(|layout| {
                layout
                    .tree
                    .workspace(target.workspace)
                    .is_some_and(|w| self.workspace_expanded(w))
                    && layout.recheck_close(target)
            })
        };
        selection.tabs.retain(&visible);
        selection.pressed_row = selection.pressed_row.filter(visible);
        selection.anchor = selection.anchor.filter(visible);
        self.tab_selection = selection;
    }

    pub(super) fn select_row(
        &mut self,
        source: TabDrag,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.button != MouseButton::Left {
            return;
        }
        let Some(layout) = &self.layout else { return };
        let Some(clicked) = layout.close_target(source.workspace, source.tab, None) else {
            return;
        };
        if !event.modifiers.platform && !event.modifiers.shift {
            self.tab_selection.pressed_row = Some(clicked);
            return;
        }
        // Capture before nested pane titles, agent buttons and drag handlers.
        window.prevent_default();
        cx.stop_propagation();
        self.pending_fold = None;
        let range = event.modifiers.shift.then(|| {
            let rows: Vec<_> = layout
                .tree
                .workspaces
                .iter()
                .filter(|w| self.workspace_expanded(w))
                .flat_map(|w| w.tabs().map(move |t| (w.id, t.id)))
                .collect();
            let index = |target: &CloseTarget| {
                rows.iter()
                    .position(|&(w, t)| w == target.workspace && Some(t) == target.tab)
            };
            let Some(end) = index(&clicked) else {
                return Vec::new();
            };
            let start = self
                .tab_selection
                .anchor
                .as_ref()
                .and_then(index)
                .unwrap_or(end);
            rows[start.min(end)..=start.max(end)]
                .iter()
                .filter_map(|&(w, t)| layout.close_target(w, t, None))
                .collect()
        });
        self.tab_selection.select(clicked, range);
        cx.notify();
    }
}
