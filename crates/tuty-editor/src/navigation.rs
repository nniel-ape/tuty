//! Document jumps remember positions in the live buffer.
use super::{Editor, Target};
use gpui_kit::{component::input::Position, *};
use std::path::{Path, PathBuf};
use tuty_extension::FileLocation;

const HISTORY_LIMIT: usize = 100;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Location {
    pub path: PathBuf,
    pub position: Option<Position>,
}

impl Location {
    pub fn relocate(&mut self, from: &Path, to: &Path) {
        self.path = super::file_actions::relocated(&self.path, from, to);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Visit {
    Open,
    Preview,
    Back,
    Forward,
    Reopen,
}

#[derive(Default)]
pub(super) struct Navigation {
    back: Vec<Location>,
    forward: Vec<Location>,
}

impl Navigation {
    pub fn available(&self, visit: Visit) -> bool {
        self.target(visit).is_some()
    }

    fn target(&self, visit: Visit) -> Option<&Location> {
        match visit {
            Visit::Back => self.back.last(),
            Visit::Forward => self.forward.last(),
            _ => None,
        }
    }

    pub fn record(&mut self, visit: Visit, origin: Option<Location>, current: Option<Location>) {
        if visit == Visit::Back {
            self.back.pop();
        } else if visit == Visit::Forward {
            self.forward.pop();
        }
        let Some(origin) = origin.filter(|place| current.as_ref() != Some(place)) else {
            return;
        };
        let stack = match visit {
            Visit::Back => &mut self.forward,
            Visit::Forward => &mut self.back,
            Visit::Open | Visit::Preview | Visit::Reopen => {
                self.forward.clear();
                &mut self.back
            }
        };
        if stack.last() != Some(&origin) {
            if stack.len() >= HISTORY_LIMIT {
                stack.remove(0);
            }
            stack.push(origin);
        }
    }

    pub fn forget_failed(&mut self, visit: Visit) {
        match visit {
            Visit::Back => {
                self.back.pop();
            }
            Visit::Forward => {
                self.forward.pop();
            }
            _ => {}
        }
    }

    pub fn relocate(&mut self, from: &Path, to: &Path) {
        for location in self.back.iter_mut().chain(&mut self.forward) {
            location.relocate(from, to);
        }
    }
}

impl Editor {
    pub(super) fn location(&self, cx: &App) -> Option<Location> {
        let doc = self.document()?;
        Some(Location {
            path: doc.path().to_path_buf(),
            position: doc.buffer().map(|b| b.input.read(cx).cursor_position()),
        })
    }

    pub(super) fn visit_history(
        &mut self,
        visit: Visit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(place) = self.navigation.target(visit).cloned() {
            self.open_at(
                FileLocation::from(place.path),
                place.position.map(Target::Stored),
                visit,
                window,
                cx,
            );
        }
    }
}
