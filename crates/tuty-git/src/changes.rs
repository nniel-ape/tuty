//! Selection and actions for the Changes sidebar. Preview navigation keeps its own cursor.
use super::{
    Area, Change, Git, Repository, Request, Row, Worker,
    repository::{Counts, Operation, Stage},
};
use anyhow::{Context as _, Result, bail};
use gpui_kit::{
    component::input::{InputEvent, InputState},
    *,
};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
};

#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct Key(Area, PathBuf);

impl From<&Change> for Key {
    fn from(change: &Change) -> Self {
        Self(change.area.clone(), change.path.clone())
    }
}

pub(super) struct ChangeList {
    pub filter: Entity<InputState>,
    collapsed: HashSet<Area>,
    multiple: Option<HashSet<Key>>,
    anchor: Option<Key>,
    pub preparing: Option<Task<()>>,
    pub next: Vec<Key>,
    pub counts: HashMap<Key, Counts>,
    count_task: Option<Task<()>>,
}

impl ChangeList {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Git>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter changed files"));
        cx.subscribe(&filter, |view, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                view.change_list.multiple = None;
                view.change_list.anchor = None;
                view.rebuild_change_rows(cx);
                cx.notify();
            }
        })
        .detach();
        Self {
            filter,
            collapsed: HashSet::new(),
            multiple: None,
            anchor: None,
            preparing: None,
            next: vec![],
            counts: HashMap::new(),
            count_task: None,
        }
    }
}

fn matches_filter(change: &Change, query: &str) -> bool {
    query.is_empty()
        || std::iter::once(&change.path)
            .chain(change.original.as_ref())
            .any(|path| path.to_string_lossy().to_lowercase().contains(query))
}

impl Git {
    pub(super) fn refresh_change_counts(&mut self, cx: &mut Context<Self>) {
        self.change_list.counts.clear();
        let (Some(repo), Ok(worker)) = (self.repo.clone(), Worker::start()) else {
            return;
        };
        let snapshot = repo.clone();
        self.change_list.count_task = Some(cx.spawn(async move |view, cx| {
            let Ok(stats) = worker
                .run(async move { Ok(snapshot.change_counts().await) })
                .await
            else {
                return;
            };
            let _ = view.update(cx, |view, cx| {
                if view
                    .repo
                    .as_ref()
                    .is_some_and(|current| std::sync::Arc::ptr_eq(current, &repo))
                {
                    view.change_list.counts = stats
                        .into_iter()
                        .map(|(area, path, count)| (Key(area, path), count))
                        .collect();
                    cx.notify();
                }
            });
        }));
    }

    pub(super) fn rebuild_change_rows(&mut self, cx: &App) {
        if self.log.is_some() {
            return;
        }
        let query = self.change_filter(cx);
        let mut rows = vec![];
        let mut offset = 0;
        for group in self.changes().chunk_by(|a, b| a.area == b.area) {
            let matching: Vec<_> = group
                .iter()
                .enumerate()
                .filter(|(_, file)| matches_filter(file, &query))
                .map(|(index, _)| offset + index)
                .collect();
            let area = &group[0].area;
            if !matching.is_empty() {
                rows.push(Row::Heading(area.clone(), matching.len()));
                if !self.change_list.collapsed.contains(area) {
                    rows.extend(matching.into_iter().map(Row::Change));
                }
            }
            offset += group.len();
        }
        let live: HashSet<_> = self.changes().iter().map(Key::from).collect();
        if let Some(selected) = &mut self.change_list.multiple {
            selected.retain(|key| live.contains(key));
        }
        self.rows = rows;
    }

    pub(super) fn change_collapsed(&self, area: &Area) -> bool {
        self.change_list.collapsed.contains(area)
    }

    pub(super) fn toggle_change_group(&mut self, area: Area, cx: &mut Context<Self>) {
        if !self.change_list.collapsed.remove(&area) {
            self.change_list.collapsed.insert(area);
        }
        self.rebuild_change_rows(cx);
        cx.notify();
    }

    fn visible_changes(&self, area: &Area) -> impl Iterator<Item = (usize, &Change)> {
        self.rows.iter().filter_map(|row| match row {
            Row::Change(index) => self
                .changes()
                .get(*index)
                .filter(|file| file.area == *area)
                .map(|file| (*index, file)),
            _ => None,
        })
    }

    pub(super) fn group_changes(&self, area: &Area) -> Vec<Change> {
        if self.change_collapsed(area) {
            return vec![];
        }
        self.visible_changes(area)
            .map(|(_, file)| file.clone())
            .collect()
    }

    pub(super) fn change_row_selected(&self, index: usize, file: &Change) -> bool {
        self.change_list.multiple.as_ref().map_or_else(
            || Some(index) == self.selected,
            |keys| keys.contains(&Key::from(file)),
        )
    }

    pub(super) fn reset_change_selection(&mut self, index: Option<usize>) {
        self.change_list.multiple = None;
        self.change_list.anchor = index
            .and_then(|index| self.changes().get(index))
            .map(Key::from);
    }

    fn change_filter(&self, cx: &App) -> String {
        self.change_list
            .filter
            .read(cx)
            .value()
            .trim()
            .to_lowercase()
    }

    pub(super) fn change_matches_filter(&self, change: &Change, cx: &App) -> bool {
        matches_filter(change, &self.change_filter(cx))
    }

    pub(super) fn reveal_requested_change(
        &mut self,
        change: &Change,
        window: AnyWindowHandle,
        cx: &mut Context<Self>,
    ) {
        self.change_list.collapsed.remove(&change.area);
        if !self.change_matches_filter(change, cx) {
            let filter = self.change_list.filter.clone();
            let _ = window.update(cx, |_, window, cx| {
                filter.update(cx, |filter, cx| filter.set_value("", window, cx));
            });
        }
    }

    pub(super) fn row_is_visible(&self, index: usize) -> bool {
        self.rows
            .iter()
            .any(|row| matches!(row, Row::Change(i) if *i == index))
    }

    pub(super) fn adjacent_visible_row(&self, forward: bool) -> Option<usize> {
        let mut visible = self.rows.iter().filter_map(|row| match row {
            Row::Change(index) => Some(*index),
            _ => None,
        });
        if forward {
            visible.find(|index| self.selected.is_none_or(|current| *index > current))
        } else {
            visible.rfind(|index| self.selected.is_none_or(|current| *index < current))
        }
    }

    pub(super) fn click_change_row(
        &mut self,
        index: usize,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(file) = self.changes().get(index) else {
            return;
        };
        let key = Key::from(file);
        let mods = event.modifiers();
        if self.log.is_none() && (mods.shift || mods.platform) {
            let anchor = self
                .change_list
                .anchor
                .as_ref()
                .filter(|anchor| anchor.0 == key.0);
            let area_matches = anchor.is_some();
            let mut selected = if area_matches {
                self.change_list.multiple.clone().unwrap_or_default()
            } else {
                HashSet::new()
            };
            if mods.shift {
                let visible: Vec<_> = self
                    .visible_changes(&key.0)
                    .map(|(_, file)| Key::from(file))
                    .collect();
                let origin = anchor.and_then(|anchor| visible.iter().position(|key| key == anchor));
                if let Some((origin, clicked)) =
                    origin.zip(visible.iter().position(|file| *file == key))
                {
                    selected = visible[origin.min(clicked)..=origin.max(clicked)]
                        .iter()
                        .cloned()
                        .collect();
                } else {
                    selected.insert(key.clone());
                }
            } else {
                if let Some(anchor) = anchor
                    && self.change_list.multiple.is_none()
                {
                    selected.insert(anchor.clone());
                }
                if !selected.remove(&key) {
                    selected.insert(key.clone());
                }
            }
            self.change_list.multiple = Some(selected);
            if !mods.shift || !area_matches {
                self.change_list.anchor = Some(key);
            }
        } else {
            self.reset_change_selection(Some(index));
        }
        self.focus.focus(window, cx);
        self.select(index, cx);
        if self.width < 590. && !mods.shift && !mods.platform {
            self.sidebar = Some(false);
        }
        if event.click_count() == 2 && !mods.shift && !mods.platform {
            self.open(None, cx);
        }
    }

    pub(super) fn selection_for_action(&self, area: Area) -> Vec<Change> {
        self.visible_changes(&area)
            .filter(|(index, file)| self.change_row_selected(*index, file))
            .map(|(_, file)| file.clone())
            .collect()
    }

    pub(super) fn stage_target_ready(&self, target: &Change) -> bool {
        if self.current() == Some(target) {
            return self.stage.is_some();
        }
        !matches!(
            self.sections
                .entries
                .iter()
                .find(|section| section.change == *target)
                .and_then(|section| section.shown_stage.as_ref()),
            Some(None)
        )
    }

    pub(super) fn can_write_changes(&self, cx: &App) -> bool {
        self.repo.is_some()
            && self.log.is_none()
            && !self.loading(Request::Refresh)
            && !self.writing(cx)
            && self.change_list.preparing.is_none()
    }

    fn next_after(&self, targets: &[Change]) -> Vec<Key> {
        if let Some(current) = self.current()
            && !targets.contains(current)
        {
            return vec![Key::from(current)];
        }
        let Some(first) = targets.first() else {
            return vec![];
        };
        let indices: Vec<_> = self.visible_changes(&first.area).collect();
        let pivot = indices
            .iter()
            .position(|(_, file)| targets.contains(file))
            .unwrap_or(0);
        indices[pivot..]
            .iter()
            .chain(indices[..pivot].iter().rev())
            .filter(|(_, file)| !targets.contains(file))
            .map(|(_, file)| Key::from(*file))
            .collect()
    }

    pub(super) fn next_change_index(&mut self, repo: &Repository) -> Option<usize> {
        let next = std::mem::take(&mut self.change_list.next);
        let index = next.iter().find_map(|key| {
            repo.changes
                .iter()
                .position(|change| Key::from(change) == *key)
        });
        if index.is_some() {
            self.reset_change_selection(None);
        }
        index
    }

    fn snapshots(&self, targets: &[Change]) -> Result<(Vec<Stage>, Vec<Change>)> {
        let mut reviewed = vec![];
        let mut unread = vec![];
        for change in targets {
            let section = self
                .sections
                .entries
                .iter()
                .find(|section| section.change == *change);
            match section.and_then(|section| section.shown_stage.as_ref()) {
                Some(Some(stage)) => reviewed.push(stage.clone()),
                Some(None) => bail!(
                    "Refresh the preview for {} before staging.",
                    change.path.display()
                ),
                None => unread.push(change.clone()),
            }
        }
        Ok((reviewed, unread))
    }

    pub(super) fn apply_changes(
        &mut self,
        area: Area,
        targets: Vec<Change>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if targets.is_empty()
            || !self.can_write_changes(cx)
            || self.sections.deferred_diff
            || targets
                .iter()
                .any(|change| change.area != area || !self.changes().contains(change))
        {
            return;
        }
        let Some(repo) = self.repo.clone() else {
            return;
        };
        let next = self.next_after(&targets);
        if area == Area::Index {
            let operation = if targets.len() == 1 {
                Operation::Unstage(targets[0].clone())
            } else {
                Operation::UnstageMany(targets)
            };
            self.write_on(repo, operation, next, cx);
            return;
        }
        if area != Area::Worktree {
            return;
        }
        let (mut reviewed, unread) = match self.snapshots(&targets) {
            Ok(snapshots) => snapshots,
            Err(error) => {
                self.write_feedback = Some((true, error.to_string()));
                cx.notify();
                return;
            }
        };
        let drafts: Vec<_> = targets
            .iter()
            .flat_map(|file| std::iter::once(&file.path).chain(file.original.as_ref()))
            .filter(|path| self.draft_paths.contains(&repo.root.join(path)))
            .collect();
        let draft_summary = (!drafts.is_empty()).then(|| {
            let mut detail = format!("{} file(s) have unsaved edits in Editor.", drafts.len());
            for path in drafts {
                detail.push_str(&format!("\n{}", path.display()));
            }
            detail
        });
        let worker = match Worker::start() {
            Ok(worker) => worker,
            Err(error) => {
                self.write_feedback = Some((true, format!("{error:#}")));
                cx.notify();
                return;
            }
        };
        let snapshot_repo = repo.clone();
        let work = async move {
            if !unread.is_empty() {
                reviewed.extend(snapshot_repo.prepare_stages(&unread).await?);
            }
            Ok(reviewed)
        };
        self.change_list.preparing = Some(cx.spawn_in(window, async move |view, cx| {
            let result = worker.run(work).await.context("Prepare selected files");
            let confirmed = if let (Ok(_), Some(detail)) = (&result, draft_summary) {
                let Ok(answer) = view.update_in(cx, |view, window, cx| {
                    (view.shown && view.log.is_none()).then(|| {
                        window.prompt(
                            PromptLevel::Warning,
                            "Stage the saved version?",
                            Some(&detail),
                            &[
                                PromptButton::cancel("Cancel"),
                                PromptButton::new("Stage Disk Version"),
                            ],
                            cx,
                        )
                    })
                }) else {
                    return;
                };
                match answer {
                    Some(answer) => matches!(answer.await, Ok(1)),
                    None => false,
                }
            } else {
                true
            };
            let _ = view.update_in(cx, |view, _, cx| {
                view.change_list.preparing = None;
                cx.notify();
                if !confirmed || !view.shown || view.writing(cx) || view.log.is_some() {
                    return;
                }
                if view.repo.as_ref().is_none_or(|current| current.root != repo.root || current.git_dir != repo.git_dir) {
                    view.write_feedback = Some((true, "The repository changed while preparing Stage. Review the refreshed changes.".into()));
                    return;
                }
                match result {
                    Ok(mut stages) => {
                        let operation = if stages.len() == 1 {
                            Operation::Stage(stages.remove(0))
                        } else {
                            Operation::StageMany(stages)
                        };
                        view.write_on(repo, operation, next, cx);
                    }
                    Err(error) => view.write_feedback = Some((true, format!("{error:#}"))),
                }
            });
        }));
        cx.notify();
    }
}
