//! A continuous viewport with inexpensive sections for patches outside its cache.
use super::{
    Area, Change, DiffFile, DiffSide, DiffState, Git, Repository, Request, Row, same_patch,
};
use crate::repository::Stage;
use gpui_kit::{
    component::diff::{DiffEvent, DiffLinePosition},
    *,
};
use std::collections::HashMap;

const NEIGHBORS: usize = 2;
const RETAIN: usize = 4;

#[derive(Default)]
pub(super) struct Sections {
    pub entries: Vec<Section>,
    next_key: usize,
    pub follow_scroll: bool,
    pub jump_on_refresh: bool,
    viewport_sections: usize,
    pub(super) deferred_diff: bool,
    presented_selection: Option<usize>,
}

pub(super) struct Section {
    pub key: usize,
    pub change: Change,
    pub preview: Option<Preview>,
    pub fresh: bool,
    pub shown_stage: Option<Option<Stage>>,
}

pub(super) struct Preview {
    pub stage: Option<Stage>,
    pub files: Vec<DiffFile>,
    pub error: Option<String>,
    pub working_file: bool,
}

impl Sections {
    fn sync(&mut self, changes: Vec<Change>) {
        let mut old = std::mem::take(&mut self.entries)
            .into_iter()
            .map(|section| {
                (
                    (section.change.area.clone(), section.change.path.clone()),
                    section,
                )
            })
            .collect::<HashMap<_, _>>();
        for change in changes {
            if let Some(section) = old.remove(&(change.area.clone(), change.path.clone()))
                && section.change == change
            {
                self.entries.push(section);
            } else {
                self.entries.push(Section {
                    key: self.next_key,
                    change,
                    preview: None,
                    fresh: false,
                    shown_stage: None,
                });
                self.next_key += 1;
            }
        }
    }

    pub fn index(&self, path: &str) -> Option<usize> {
        let key = path
            .strip_prefix("file-")?
            .split_once('-')?
            .0
            .parse::<usize>()
            .ok()?;
        self.entries.iter().position(|section| section.key == key)
    }

    fn mark_presented(&mut self) {
        for section in &mut self.entries {
            if let Some(preview) = &section.preview {
                section.shown_stage = Some(preview.stage.clone());
            }
        }
    }

    fn documents(&self) -> Vec<DiffFile> {
        self.entries
            .iter()
            .flat_map(|section| {
                if let Some(preview) = &section.preview
                    && !preview.files.is_empty()
                {
                    return preview.files.clone();
                }
                vec![DiffFile::unchanged(
                    section.change.preview_path(section.key, 0),
                    "",
                )]
            })
            .collect()
    }
}

async fn load(repo: &Repository, change: &Change, key: usize, full: bool) -> Preview {
    let working_file =
        matches!(change.area, Area::Commit(_)) && repo.root.join(&change.path).is_file();
    let stage = if change.area == Area::Worktree {
        repo.prepare_stage(change).await.ok()
    } else {
        None
    };
    let patch = repo.patch_with_key(change, full, Some(key)).await;
    if let Some(stage) = &stage
        && let Err(error) = repo.verify_stage(stage).await
    {
        return Preview {
            stage: None,
            files: vec![],
            error: Some(format!("{error:#}")),
            working_file,
        };
    }
    match patch {
        Ok(files) => Preview {
            stage,
            files,
            error: None,
            working_file,
        },
        Err(error) => Preview {
            stage,
            files: vec![],
            error: Some(format!("{error:#}")),
            working_file,
        },
    }
}

impl Git {
    pub(super) fn set_file_selection(&mut self, index: usize) {
        self.selected = self.changes().get(index).map(|_| index);
        if let Some(row) = self
            .rows
            .iter()
            .position(|row| matches!(row, Row::Change(i) if *i == index))
        {
            self.files.scroll_to_item(row, ScrollStrategy::Nearest);
        }
    }

    pub(super) fn follow_section(&mut self, key: usize, cx: &mut Context<Self>) {
        if !self.sections.follow_scroll || self.loading(Request::Refresh) {
            return;
        }
        let Some(index) = self
            .sections
            .entries
            .iter()
            .position(|section| section.key == key)
        else {
            return;
        };
        if self.selected != Some(index) {
            self.set_file_selection(index);
            if self.sections.deferred_diff {
                self.sync_diff(false, cx);
            } else {
                self.sections.presented_selection = Some(key);
            }
            self.update_section_actions();
            cx.notify();
        }
        if self.pending.is_none() {
            self.load_sections(false, cx);
        }
    }

    pub(super) fn update_section_actions(&mut self) {
        let preview = self
            .selected
            .and_then(|index| self.sections.entries.get(index))
            .filter(|section| section.fresh)
            .and_then(|section| section.preview.as_ref());
        self.stage = (!self.sections.deferred_diff)
            .then(|| preview.and_then(|preview| preview.stage.clone()))
            .flatten();
        self.error = preview.and_then(|preview| preview.error.clone());
    }

    pub(super) fn load_sections(&mut self, force: bool, cx: &mut Context<Self>) {
        let Some(index) = self.selected else {
            return;
        };
        self.load_sections_at(index, force, cx);
    }

    pub(super) fn visible_section(
        &mut self,
        key: usize,
        first: bool,
        capacity: usize,
        cx: &mut Context<Self>,
    ) {
        self.sections.viewport_sections = capacity;
        if first {
            self.follow_section(key, cx);
        }
        if self.pending.is_some() {
            return;
        }
        if let Some(index) = self
            .sections
            .entries
            .iter()
            .position(|section| section.key == key && !section.fresh)
        {
            self.load_sections_at(index, false, cx);
        }
    }

    fn load_sections_at(&mut self, index: usize, force: bool, cx: &mut Context<Self>) {
        let Some(repo) = self.repo.clone() else {
            return;
        };
        let full = self.full;
        let start = index.saturating_sub(NEIGHBORS);
        let end = (index + NEIGHBORS + 1).min(self.sections.entries.len());
        let mut jobs = (start..end)
            .filter_map(|i| {
                let section = &self.sections.entries[i];
                (force || !section.fresh).then(|| (i, section.key, section.change.clone()))
            })
            .collect::<Vec<_>>();
        jobs.sort_by_key(|(i, _, _)| i.abs_diff(index));
        if jobs.is_empty() {
            return;
        }
        self.request(
            Request::Patch,
            async move {
                let mut previews = Vec::with_capacity(jobs.len());
                for (index, key, change) in jobs {
                    previews.push((index, key, load(&repo, &change, key, full).await));
                }
                Ok(previews)
            },
            move |view, previews, cx| {
                for (index, key, preview) in previews {
                    if let Some(section) = view.sections.entries.get_mut(index)
                        && section.key == key
                    {
                        section.preview = Some(preview);
                        section.fresh = true;
                    }
                }
                let active = view.selected.unwrap_or(index);
                for (i, section) in view.sections.entries.iter_mut().enumerate() {
                    if i.abs_diff(active) > RETAIN.max(view.sections.viewport_sections)
                        && i.abs_diff(index) > RETAIN
                    {
                        section.preview = None;
                        section.fresh = false;
                    }
                }
                view.update_section_actions();
                view.sync_diff(false, cx);
            },
            cx,
        );
    }

    pub(super) fn sync_sections(&mut self, jump: bool, cx: &mut Context<Self>) {
        if self.loading(Request::Refresh) {
            return;
        }
        if jump {
            self.sections.follow_scroll = false;
        }
        self.sections.sync(self.changes().to_vec());
        self.sync_diff(jump, cx);
    }

    fn sync_diff(&mut self, jump: bool, cx: &mut Context<Self>) {
        let files = self.sections.documents();
        if files.is_empty() {
            self.diff = None;
            self.sections.deferred_diff = false;
            self.sections.presented_selection = None;
            return;
        }
        let Some(index) = self
            .selected
            .and_then(|index| self.sections.entries.get(index))
        else {
            return;
        };
        let header = index.change.preview_path(index.key, 0);
        let selected_key = index.key;
        let context_lines = if self.full { None } else { Some(6) };
        if let Some(diff) = &self.diff {
            diff.update(cx, |state, cx| {
                let changed = !same_patch(state.files(), &files);
                if changed
                    && !jump
                    && self.sections.presented_selection == Some(selected_key)
                    && state.selected_lines().is_none()
                    && !state.selected_text(cx).is_empty()
                {
                    let selected_files = |files: &[DiffFile]| {
                        files
                            .iter()
                            .filter(|file| {
                                self.sections.index(file.path().as_str()) == self.selected
                            })
                            .cloned()
                            .collect::<Vec<_>>()
                    };
                    if same_patch(&selected_files(state.files()), &selected_files(&files)) {
                        // Keep the text selection while only neighboring sections
                        // change. The selected file and its actions must agree.
                        self.sections.deferred_diff = true;
                        self.stage = None;
                        return;
                    }
                }
                self.sections.deferred_diff = false;
                if changed {
                    let anchor = [DiffSide::Modified, DiffSide::Original]
                        .into_iter()
                        .filter_map(|side| state.top_visible_line(side))
                        .find(|at| self.sections.index(at.path().as_str()) == self.selected);
                    let selection = state.selected_lines();
                    state.set_files(files, cx);
                    if !jump
                        && let Some(anchor) = anchor
                        && state.has_line(&anchor)
                    {
                        state.scroll_to_line(anchor, cx);
                    } else {
                        state.scroll_to_file(&header, cx);
                    }
                    if let Some(selection) = selection {
                        let start = DiffLinePosition::new(
                            selection.path().clone(),
                            selection.side(),
                            selection.start(),
                        );
                        let end = DiffLinePosition::new(
                            selection.path().clone(),
                            selection.end_side(),
                            selection.end(),
                        );
                        if state.has_line(&start) && state.has_line(&end) {
                            state.set_selected_lines(Some(selection), cx);
                        }
                    }
                } else if jump {
                    state.scroll_to_file(&header, cx);
                }
                if state.context_lines() != context_lines {
                    state.set_context_lines(context_lines, cx);
                }
            });
            if !self.sections.deferred_diff {
                self.sections.presented_selection = Some(selected_key);
                self.sections.mark_presented();
            }
            self.update_section_actions();
        } else {
            self.sections.deferred_diff = false;
            self.sections.presented_selection = Some(selected_key);
            self.sections.mark_presented();
            let diff = cx.new(|cx| {
                let mut state = DiffState::new(files, cx)
                    .with_mode(self.mode)
                    .with_context_lines(context_lines);
                state.scroll_to_file(&header, cx);
                state
            });
            cx.subscribe(&diff, |view, _, event: &DiffEvent, cx| {
                if matches!(event, DiffEvent::Scrolled) {
                    view.sections.follow_scroll = true;
                    cx.notify();
                }
            })
            .detach();
            cx.observe(&diff, |view, diff, cx| {
                if view.sections.deferred_diff
                    && view.diff.as_ref() == Some(&diff)
                    && diff.read(cx).selected_text(cx).is_empty()
                {
                    view.sync_diff(false, cx);
                    cx.notify();
                }
            })
            .detach();
            self.diff = Some(diff);
        }
    }
}
