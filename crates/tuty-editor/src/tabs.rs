use super::{
    Document, Editor, Target, file_icon, name,
    navigation::{Location, Visit},
};
use gpui_kit::{
    assets::IconName,
    component::{
        ActiveTheme, Icon, Sizable,
        button::{Button, ButtonVariants},
        menu::{ContextMenuExt, PopupMenuItem},
        tooltip::Tooltip,
    },
    prelude::FluentBuilder,
    *,
};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};
use tuty_extension::FileLocation;

const CLOSED_LIMIT: usize = 32;

#[derive(Default)]
pub(super) struct Tabs {
    pinned: HashSet<EntityId>,
    recent: Vec<EntityId>,
    pub(super) recent_files: Vec<std::path::PathBuf>,
    pub closed: Vec<Closed>,
    switcher: Option<Switcher>,
}

pub(super) struct Closed {
    pub location: Location,
    pub pinned: bool,
}

struct Switcher {
    ids: Vec<EntityId>,
    selected: usize,
}

impl Switcher {
    fn remove_closed(&mut self, closed: &[EntityId]) -> bool {
        let focused = self.ids[self.selected];
        self.ids.retain(|id| !closed.contains(id));
        if self.ids.is_empty() {
            return false;
        }
        self.selected = self
            .ids
            .iter()
            .position(|id| *id == focused)
            .unwrap_or_else(|| self.selected.min(self.ids.len() - 1));
        true
    }
}

#[derive(Clone, Copy)]
struct TabDrag {
    editor: EntityId,
    tab: EntityId,
}

struct DragLabel(String);

impl Render for DragLabel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .bg(cx.theme().popover)
            .text_color(cx.theme().popover_foreground)
            .rounded_md()
            .shadow_md()
            .px_3()
            .py_1()
            .child(self.0.clone())
    }
}

fn captions(paths: &[&Path]) -> Vec<String> {
    let names: Vec<_> = paths.iter().map(|path| name(path)).collect();
    let mut groups = HashMap::<&str, Vec<usize>>::new();
    for (index, label) in names.iter().enumerate() {
        groups.entry(label).or_default().push(index);
    }
    let mut labels = names.clone();
    for indices in groups.values().filter(|group| group.len() > 1) {
        let parents: Vec<Vec<_>> = indices
            .iter()
            .map(|&index| {
                paths[index]
                    .parent()
                    .into_iter()
                    .flat_map(|parent| parent.components().rev())
                    .map(|component| component.as_os_str())
                    .collect()
            })
            .collect();
        let common = (0..parents[0].len())
            .take_while(|&i| {
                parents
                    .iter()
                    .all(|other| other.get(i) == parents[0].get(i))
            })
            .count();
        for (i, &index) in indices.iter().enumerate() {
            let rest = &parents[i][common..];
            let length = (1..=rest.len())
                .find(|&len| {
                    parents.iter().enumerate().all(|(j, other)| {
                        i == j || other[common..].get(..len) != Some(&rest[..len])
                    })
                })
                .unwrap_or(rest.len());
            let suffix = if length == 0 {
                paths[index]
                    .parent()
                    .unwrap_or(Path::new("."))
                    .display()
                    .to_string()
            } else {
                rest[..length]
                    .iter()
                    .rev()
                    .collect::<std::path::PathBuf>()
                    .display()
                    .to_string()
            };
            labels[index] = format!("{} · {suffix}", names[index]);
        }
    }
    labels
}

impl Tabs {
    pub(super) fn take_closed(&mut self, path: &Path) -> Option<Closed> {
        let index = self
            .closed
            .iter()
            .rposition(|tab| tab.location.path == path)?;
        Some(self.closed.remove(index))
    }

    pub fn remember(&mut self, id: EntityId, path: &Path) {
        self.recent_files.retain(|file| file != path);
        self.recent_files.insert(0, path.to_path_buf());
        self.recent_files.truncate(64);
        self.recent.retain(|tab| *tab != id);
        self.recent.insert(0, id);
    }
}

impl Editor {
    fn tab_index(&self, id: EntityId) -> Option<usize> {
        self.documents.iter().position(|doc| doc.id() == id)
    }

    pub(super) fn tab_captions(&self) -> Vec<String> {
        captions(
            &self
                .documents
                .iter()
                .map(Document::path)
                .collect::<Vec<_>>(),
        )
    }

    pub(super) fn tab_available(&self, command: &str, cx: &App) -> bool {
        if self.file_operation {
            return false;
        }
        match command {
            "reopen-tab" => !self.tab_state.closed.is_empty(),
            "switch-document" => self.documents.len() > 1 && self.project.picker.is_none(),
            "save-all" => self.documents.iter().filter_map(Document::buffer).any(|b| {
                !b.saving
                    && !b.input.read(cx).is_composing()
                    && (b.dirty || b.input.read(cx).text() != &b.saved)
            }),
            _ => false,
        }
    }

    fn move_tab(&mut self, source: EntityId, target: EntityId, cx: &mut Context<Self>) {
        if source == target
            || self.tab_state.pinned.contains(&source) != self.tab_state.pinned.contains(&target)
        {
            return;
        }
        let (Some(from), Some(to)) = (self.tab_index(source), self.tab_index(target)) else {
            return;
        };
        let active = self.document().map(Document::id);
        let doc = self.documents.remove(from);
        self.documents.insert(to, doc);
        self.active = active.and_then(|id| self.tab_index(id));
        cx.notify();
    }

    pub(super) fn set_tab_pin(&mut self, id: EntityId, pinned: bool, cx: &mut Context<Self>) {
        let Some(index) = self.tab_index(id) else {
            return;
        };
        let active = self.document().map(Document::id);
        if pinned {
            self.tab_state.pinned.insert(id);
        } else {
            self.tab_state.pinned.remove(&id);
        }
        let doc = self.documents.remove(index);
        let boundary = self
            .documents
            .iter()
            .take_while(|doc| self.tab_state.pinned.contains(&doc.id()))
            .count();
        self.documents.insert(boundary, doc);
        self.active = active.and_then(|id| self.tab_index(id));
        if let Some(active) = self.active {
            self.tabs.scroll_to_item(active);
        }
        cx.notify();
    }

    pub(super) fn reopen_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.tab_state.closed.retain(|tab| {
            self.documents
                .iter()
                .all(|doc| doc.path() != tab.location.path)
        });
        if let Some(closed) = self.tab_state.closed.last() {
            self.open_at(
                FileLocation::from(closed.location.path.clone()),
                closed.location.position.map(Target::Stored),
                Visit::Reopen,
                window,
                cx,
            );
        }
    }

    pub(super) fn close_file(&mut self, id: EntityId, window: &mut Window, cx: &mut Context<Self>) {
        self.close_tabs(vec![id], window, cx);
    }

    fn close_tabs(&mut self, ids: Vec<EntityId>, window: &mut Window, cx: &mut Context<Self>) {
        if self.file_operation || ids.is_empty() {
            return;
        }
        let confirm = self.confirm(Some(ids.clone()), window, cx);
        cx.spawn_in(window, async move |view, cx| {
            if !confirm.await {
                return;
            }
            let _ = view.update_in(cx, |view, w, cx| {
                let active = view.document().map(Document::id);
                let old_index = view.active.unwrap_or_default();
                let mut closed = Vec::new();
                view.documents.retain(|doc| {
                    let id = doc.id();
                    if !ids.contains(&id) {
                        return true;
                    }
                    closed.push((
                        id,
                        Closed {
                            location: Location {
                                path: doc.path().to_path_buf(),
                                position: doc.buffer().map(|b| b.input.read(cx).cursor_position()),
                            },
                            pinned: view.tab_state.pinned.remove(&id),
                        },
                    ));
                    false
                });
                closed.sort_by_key(|(id, _)| Some(*id) == active);
                view.tab_state
                    .closed
                    .extend(closed.into_iter().map(|(_, record)| record));
                if view.tab_state.closed.len() > CLOSED_LIMIT {
                    let excess = view.tab_state.closed.len() - CLOSED_LIMIT;
                    view.tab_state.closed.drain(..excess);
                }
                view.tab_state.recent.retain(|id| !ids.contains(id));
                if view
                    .tab_state
                    .switcher
                    .as_mut()
                    .is_some_and(|switcher| !switcher.remove_closed(&ids))
                {
                    view.dismiss_document_switcher();
                }
                let next = active.and_then(|id| view.tab_index(id)).or_else(|| {
                    view.documents
                        .len()
                        .checked_sub(1)
                        .map(|last| old_index.min(last))
                });
                if let Some(index) = next {
                    view.select(index, None, w, cx);
                } else {
                    view.active = None;
                    view.changed(cx);
                }
                view.focus_handle(cx).focus(w, cx);
            });
        })
        .detach();
    }

    pub(super) fn save_all(&self, window: &mut Window, cx: &mut Context<Self>) {
        for buffer in self.documents.iter().filter_map(Document::buffer) {
            buffer.finish_cancellation(window, cx);
        }
        cx.defer_in(window, |view, _, cx| {
            let pending = view
                .documents
                .iter()
                .filter_map(Document::buffer)
                .filter(|b| b.dirty && !b.saving && !b.input.read(cx).is_composing())
                .map(|b| b.input.entity_id())
                .collect::<Vec<_>>();
            cx.spawn(async move |view, cx| {
                // Report every failed file even when later saves succeed.
                let mut failures = Vec::new();
                for id in pending {
                    let Ok(save) = view.update(cx, |view, cx| view.save(id, cx)) else {
                        return;
                    };
                    if !save.await {
                        let Ok(error) = view.update(cx, |view, _| view.error.take()) else {
                            return;
                        };
                        if let Some(error) = error {
                            failures.push(error);
                        }
                    }
                }
                if !failures.is_empty() {
                    let _ = view.update(cx, |view, cx| {
                        view.error = Some(failures.join("\n"));
                        cx.notify();
                    });
                }
            })
            .detach();
        });
    }

    pub(super) fn switch_documents(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(switcher) = &mut self.tab_state.switcher {
            switcher.selected = (switcher.selected + 1) % switcher.ids.len();
        } else {
            let ids: Vec<_> = self
                .tab_state
                .recent
                .iter()
                .copied()
                .filter(|id| self.tab_index(*id).is_some())
                .collect();
            if ids.len() < 2 {
                return;
            }
            self.tab_state.switcher = Some(Switcher { ids, selected: 1 });
        }
        self.focus.focus(window, cx);
        cx.notify();
    }

    pub(super) fn document_switcher_open(&self) -> bool {
        self.tab_state.switcher.is_some()
    }

    pub(super) fn dismiss_document_switcher(&mut self) {
        self.tab_state.switcher = None;
    }

    fn pick_document(&mut self, id: EntityId, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss_document_switcher();
        if let Some(index) = self.tab_index(id) {
            self.loading = None;
            self.select(index, None, window, cx);
        } else {
            self.focus_handle(cx).focus(window, cx);
        }
        cx.notify();
    }

    pub(super) fn document_switch_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(switcher) = &mut self.tab_state.switcher else {
            return;
        };
        match event.keystroke.key.as_str() {
            "up" => {
                switcher.selected =
                    (switcher.selected + switcher.ids.len() - 1) % switcher.ids.len()
            }
            "down" => switcher.selected = (switcher.selected + 1) % switcher.ids.len(),
            "enter" => {
                let id = switcher.ids[switcher.selected];
                self.pick_document(id, window, cx);
            }
            "escape" => {
                self.dismiss_document_switcher();
                self.focus_handle(cx).focus(window, cx);
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn document_switcher(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let switcher = self.tab_state.switcher.as_ref()?;
        let theme = cx.theme();
        let labels = self.tab_captions();
        let start = switcher.selected.saturating_sub(7);
        Some(
            div()
                .id("editor-document-switcher")
                .test_support()
                .role(Role::Group)
                .aria_label("Recent documents")
                .absolute()
                .top(px(40.))
                .left_1_4()
                .w_1_2()
                .min_w_0()
                .bg(theme.popover)
                .text_color(theme.popover_foreground)
                .rounded_md()
                .border_1()
                .border_color(theme.border)
                .shadow_md()
                .p_1()
                .on_mouse_down_out(cx.listener(|view, _: &MouseDownEvent, w, cx| {
                    view.dismiss_document_switcher();
                    view.focus_handle(cx).focus(w, cx);
                    cx.notify();
                }))
                .children(
                    switcher
                        .ids
                        .iter()
                        .enumerate()
                        .skip(start)
                        .take(8)
                        .filter_map(|(row, &id)| {
                            let index = self.tab_index(id)?;
                            let label = labels[index].clone();
                            Some(
                                div()
                                    .id(("switch-document", id))
                                    .test_support()
                                    .role(Role::Button)
                                    .aria_label(label.clone())
                                    .cursor_pointer()
                                    .rounded_sm()
                                    .px_2()
                                    .py_1()
                                    .truncate()
                                    .when(row == switcher.selected, |el| el.bg(theme.list_active))
                                    .child(label)
                                    .on_click(cx.listener(move |view, _, w, cx| {
                                        view.pick_document(id, w, cx)
                                    })),
                            )
                        }),
                )
                .into_any_element(),
        )
    }

    pub(super) fn file_tab(
        &self,
        index: usize,
        doc: &Document,
        label: String,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let active = self.active == Some(index);
        let id = doc.id();
        let pinned = self.tab_state.pinned.contains(&id);
        let path = doc.path().display().to_string();
        let menu = cx.weak_entity();
        let drag_label = label.clone();
        let editor = cx.entity_id();
        div()
            .id(("file-tab", id))
            .test_support()
            .role(Role::Button)
            .aria_label(label.clone())
            .flex_shrink_0()
            .flex()
            .gap_1p5()
            .px_2()
            .items_center()
            .h_full()
            .cursor_pointer()
            .border_r_1()
            .border_color(theme.border)
            .when(active, |d| {
                d.bg(theme.background)
                    .border_t_2()
                    .border_color(theme.primary)
                    .border_r_0()
            })
            .when(!active, |d| {
                d.text_color(theme.muted_foreground)
                    .hover(|d| d.bg(theme.list_hover))
            })
            .tooltip({
                let path = path.clone();
                move |w, cx| Tooltip::new(path.clone()).build(w, cx)
            })
            .on_drag(TabDrag { editor, tab: id }, move |_, _, _, cx| {
                cx.new(|_| DragLabel(drag_label.clone()))
            })
            .drag_over::<TabDrag>(|d, _, _, cx| d.bg(cx.theme().list_active))
            .on_drop(cx.listener(move |view, drag: &TabDrag, _, cx| {
                if drag.editor == editor {
                    view.move_tab(drag.tab, id, cx);
                }
            }))
            .on_click(cx.listener(move |view, _, w, cx| view.pick_document(id, w, cx)))
            .context_menu(move |popup, _, _| {
                let pin = menu.clone();
                let others = menu.clone();
                let right = menu.clone();
                let path = path.clone();
                popup
                    .item(
                        PopupMenuItem::new(if pinned { "Unpin Tab" } else { "Pin Tab" }).on_click(
                            move |_, _, cx| {
                                let _ =
                                    pin.update(cx, |view, cx| view.set_tab_pin(id, !pinned, cx));
                            },
                        ),
                    )
                    .separator()
                    .item(
                        PopupMenuItem::new("Close Others").on_click(move |_, w, cx| {
                            let _ = others.update(cx, |view, cx| {
                                let ids = view
                                    .documents
                                    .iter()
                                    .map(Document::id)
                                    .filter(|other| {
                                        *other != id && !view.tab_state.pinned.contains(other)
                                    })
                                    .collect();
                                view.close_tabs(ids, w, cx);
                            });
                        }),
                    )
                    .item(
                        PopupMenuItem::new("Close to Right").on_click(move |_, w, cx| {
                            let _ = right.update(cx, |view, cx| {
                                if let Some(index) = view.tab_index(id) {
                                    let ids = view.documents[index + 1..]
                                        .iter()
                                        .map(Document::id)
                                        .filter(|other| !view.tab_state.pinned.contains(other))
                                        .collect();
                                    view.close_tabs(ids, w, cx);
                                }
                            });
                        }),
                    )
                    .separator()
                    .item(PopupMenuItem::new("Copy Path").on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(path.clone()));
                    }))
            })
            .child(
                Icon::new(if pinned {
                    IconName::Pin
                } else {
                    file_icon(doc.path())
                })
                .small(),
            )
            .child(div().max_w(px(220.)).truncate().text_sm().child(label))
            .when(doc.buffer().is_some_and(|b| b.dirty), |d| {
                d.child(div().rounded_full().size(px(6.)).bg(theme.primary))
            })
            .child(
                Button::new(("close-file", id))
                    .ghost()
                    .xsmall()
                    .icon(IconName::X)
                    .accessibility_label("Close file")
                    .on_click(cx.listener(move |view, _, w, cx| {
                        cx.stop_propagation();
                        view.close_file(id, w, cx);
                    })),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{Path, captions};

    #[test]
    fn distinguishes_duplicate_names_with_parent_paths() {
        let paths = [
            "/project/crates/editor/src/lib.rs",
            "/project/crates/git/src/lib.rs",
            "/project/examples/editor/src/lib.rs",
            "/project/main.rs",
        ]
        .map(Path::new);
        assert_eq!(
            captions(&paths),
            [
                "lib.rs · crates/editor",
                "lib.rs · git",
                "lib.rs · examples/editor",
                "main.rs"
            ]
        );
    }
}
