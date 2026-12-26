use super::{Builtin, Origin, WorkspaceView, commands::ReopenTab};
use gpui_kit::{
    assets::IconName,
    component::{ActiveTheme, Icon, Sizable, input::Input, scroll::ScrollableElement},
    prelude::FluentBuilder,
    *,
};
use tuty_protocol::{AgentState, LayoutAction, SessionId, SurfaceId, Tab, WorkspaceId};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Target {
    Builtin(Builtin),
    Mailbox {
        command: Builtin,
        session: SessionId,
    },
    Extension {
        surface: tuty_protocol::SurfaceId,
        id: &'static str,
    },
    Contribution {
        key: &'static str,
        id: &'static str,
    },
    Navigate(LayoutAction),
    User {
        workspace: WorkspaceId,
        id: String,
    },
}
impl Target {
    fn element_id(&self) -> String {
        format!("palette-result-{self:?}")
    }
}
struct Row {
    title: String,
    detail: String,
    hint: String,
    icon: IconName,
    target: Target,
    score: (u8, usize),
}

pub(super) struct Palette {
    pub origin: Origin,
    mail_source: Option<SessionId>,
    pub query: SharedString,
    selected: Option<Target>,
    scroll: ScrollHandle,
}

impl Palette {
    fn selected_index(&self, rows: &[Row]) -> Option<usize> {
        let target = self.selected.as_ref()?;
        rows.iter().position(|row| &row.target == target)
    }
}

impl WorkspaceView {
    pub(super) fn next_waiting_agent(&self) -> Option<SurfaceId> {
        let layout = self.layout.as_ref()?;
        let current = self.presented_focus();
        let mut wrapped = None;
        let mut after_current = current.is_none();
        for surface in layout
            .tree
            .workspaces
            .iter()
            .flat_map(|w| w.tabs())
            .flat_map(Tab::surfaces)
        {
            if Some(surface) == current {
                after_current = true;
                continue;
            }
            if self
                .activity(surface)
                .and_then(|a| a.agent.as_ref())
                .is_some_and(|agent| agent.state == AgentState::Waiting)
            {
                if after_current {
                    return Some(surface);
                }
                wrapped.get_or_insert(surface);
            }
        }
        wrapped
    }

    pub(super) fn show_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.palette_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.palette = Some(Palette {
            origin: self.origin(),
            mail_source: self.mail_session(),
            query: "".into(),
            selected: None,
            scroll: ScrollHandle::new(),
        });
        cx.focus_view(&self.palette_input, window);
        cx.notify();
    }

    pub(super) fn reveal_palette_selection(&self, cx: &App) {
        if let Some(palette) = &self.palette
            && let Some(i) = palette.selected_index(&self.rows(cx))
        {
            palette.scroll.scroll_to_item(i);
        }
    }

    pub(super) fn select_first(&mut self, cx: &App) {
        // An empty query can promote any command, including Quit-like
        // actions and user scripts. Require a deliberate selection first.
        let first = self
            .palette
            .as_ref()
            .filter(|palette| !palette.query.trim().is_empty())
            .and_then(|_| self.rows(cx).into_iter().next())
            .map(|row| row.target);
        if let Some(palette) = &mut self.palette {
            palette.selected = first;
            palette.scroll.scroll_to_top_of_item(0);
        }
    }

    fn rows(&self, cx: &App) -> Vec<Row> {
        let Some(palette) = &self.palette else {
            return Vec::new();
        };
        let query = palette.query.trim().to_lowercase();
        let mut rows = Vec::new();
        let mut add = |title: &str, detail: String, path: Option<&str>, icon: IconName, target| {
            // Shared context alone should yield one tab result.
            let context = if matches!(target, Target::Navigate(LayoutAction::Focus { .. })) {
                ""
            } else {
                &detail
            };
            if let Some(score) = rank(&query, title, context, path) {
                let mut hint = format!("{title}\n{detail}");
                if let Some(path) = path
                    && !detail.ends_with(path)
                {
                    hint.push('\n');
                    hint.push_str(path);
                }
                rows.push(Row {
                    title: title.into(),
                    detail,
                    hint,
                    icon,
                    target,
                    score,
                });
                true
            } else {
                false
            }
        };
        let tab = self.tab_at(palette.origin);
        for &builtin in Builtin::ALL {
            let mailbox = matches!(builtin, Builtin::SendMessage | Builtin::OpenInbox);
            if mailbox && let Some(session) = palette.mail_source.filter(|_| self.connected) {
                add(
                    builtin.title(),
                    "Command".into(),
                    None,
                    builtin.icon(),
                    Target::Mailbox {
                        command: builtin,
                        session,
                    },
                );
            } else if !mailbox && self.available(builtin, cx) {
                let keys = builtin.shortcut(cx);
                let title = if palette
                    .origin
                    .surface
                    .is_some_and(|id| self.extensions.contains_key(&id))
                    && builtin.title().starts_with("Move terminal")
                {
                    builtin.title().replace("terminal", "pane")
                } else if builtin == Builtin::ReopenClosedTab
                    && matches!(self.reopen_target(), Some(ReopenTab::NewShell(_)))
                {
                    "Reopen Tab with New Shell".to_owned()
                } else {
                    builtin.tab_title(tab, self.zoomed).to_owned()
                };
                add(
                    &title,
                    if keys.is_empty() {
                        "Command".into()
                    } else {
                        format!("Command  ·  {keys}")
                    },
                    None,
                    builtin.tab_icon(tab),
                    Target::Builtin(builtin),
                );
            }
        }
        if let Some(surface) = self.presented_focus()
            && let Some(instance) = self.extensions.get(&surface)
            && let Some(icon) = self.extension_icon(surface)
        {
            for (command, binding) in instance.commands(cx) {
                let shortcut = super::custom::shortcut_label(binding).unwrap_or_default();
                add(
                    command.title,
                    format!("Command  ·  {shortcut}"),
                    None,
                    icon,
                    Target::Extension {
                        surface,
                        id: command.id,
                    },
                );
            }
        }
        for (registration, command) in self.contribution_commands(palette.origin, cx) {
            add(
                command.title,
                format!("Command  ·  {}", command.shortcut),
                None,
                registration.icon,
                Target::Contribution {
                    key: registration.key,
                    id: command.id,
                },
            );
        }
        if let Some(workspace) = palette.origin.workspace.filter(|id| {
            palette.origin.scene.is_none()
                && self.connected
                && self
                    .layout
                    .as_ref()
                    .is_some_and(|layout| layout.tree.workspace(*id).is_some())
        }) {
            for (command, binding) in &self.custom.items {
                let detail = binding
                    .as_ref()
                    .and_then(super::custom::shortcut_label)
                    .map_or_else(
                        || "User command".into(),
                        |key| format!("User command  ·  {key}"),
                    );
                add(
                    &command.title,
                    detail,
                    None,
                    IconName::Play,
                    Target::User {
                        workspace,
                        id: command.id.clone(),
                    },
                );
            }
        }
        if let Some(layout) = self.layout.as_ref().filter(|_| self.connected) {
            for workspace in &layout.tree.workspaces {
                let path = workspace.root.to_string_lossy();
                add(
                    self.effective_workspace_name(workspace),
                    format!("Workspace  ·  {path}"),
                    Some(&path),
                    IconName::Folder,
                    Target::Navigate(LayoutAction::ActivateWorkspace {
                        workspace: workspace.id,
                    }),
                );
                for (n, tab) in workspace.tabs.iter().enumerate() {
                    let project = self.effective_workspace_name(workspace);
                    let mut found_pane = false;
                    if !query.is_empty() {
                        for surface in tab.surfaces() {
                            let Some(info) =
                                layout.surface(surface).filter(|s| s.extension.is_none())
                            else {
                                continue;
                            };
                            let title = self.surface_title(tab, surface, cx);
                            let directory = info.directory.to_string_lossy();
                            let side = super::sidebar::pane_label(tab, surface);
                            let tab_name = if !tab.automatic_title && title != tab.name {
                                tab.name.clone()
                            } else {
                                format!("Tab {}", n + 1)
                            };
                            let mut detail = format!("{side}{project} · {tab_name}");
                            if let Some(folder) = info.directory.file_name()
                                && folder != project
                                && folder != title.as_str()
                            {
                                detail.push_str(" · ");
                                detail.push_str(&folder.to_string_lossy());
                            }
                            found_pane |= add(
                                &title,
                                detail,
                                Some(&directory),
                                IconName::SquareTerminal,
                                Target::Navigate(LayoutAction::Focus { surface }),
                            );
                        }
                    }
                    if found_pane {
                        continue;
                    }
                    add(
                        &self.tab_title(tab, cx),
                        format!(
                            "Tab {}  ·  {}",
                            n + 1,
                            self.effective_workspace_name(workspace)
                        ),
                        Some(&path),
                        if tab.right.is_some() {
                            super::split::icon(tab)
                        } else {
                            self.extension_icon(tab.focus)
                                .unwrap_or(IconName::SquareTerminal)
                        },
                        Target::Navigate(LayoutAction::ActivateTab {
                            workspace: workspace.id,
                            tab: tab.id,
                        }),
                    );
                }
            }
        }
        if query.is_empty() {
            promote_recent(&mut rows, crate::command_history::keys(cx), |target| {
                self.history_key(target)
            });
        } else {
            rows.sort_by_key(|row| row.score);
        }
        rows
    }

    fn history_key(&self, target: &Target) -> Option<String> {
        match target {
            Target::Builtin(command) | Target::Mailbox { command, .. } => {
                Some(command.history_key())
            }
            Target::Extension { surface, id } => self
                .extensions
                .get(surface)
                .map(|instance| format!("extension:{}:{id}", instance.key)),
            Target::Contribution { key, id } => Some(format!("contribution:{key}:{id}")),
            Target::User { id, .. } => Some(format!("user:{id}")),
            Target::Navigate(_) => None,
        }
    }

    fn dismiss_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.take().is_some() {
            self.restore_focus(window, cx);
            cx.notify();
        }
    }

    fn palette_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(palette) = &self.palette else { return };
        let key = event.keystroke.key.as_str();
        match key {
            "escape" => self.dismiss_palette(window, cx),
            "enter" => {
                let rows = self.rows(cx);
                if let Some(i) = palette.selected_index(&rows) {
                    self.target(rows[i].target.clone(), window, cx);
                }
            }
            "up" | "down" | "pageup" | "pagedown" => {
                let rows = self.rows(cx);
                let current = palette.selected_index(&rows);
                let page = palette
                    .scroll
                    .bottom_item()
                    .saturating_sub(palette.scroll.top_item())
                    .max(1);
                let last = rows.len().saturating_sub(1);
                let next = match (key, current) {
                    ("up", Some(0) | None) => last,
                    ("up", Some(i)) => i - 1,
                    ("down", Some(i)) if i < last => i + 1,
                    ("pageup", Some(i)) => i.saturating_sub(page),
                    ("pagedown", Some(i)) => (i + page).min(last),
                    _ => 0,
                };
                if let Some(palette) = &mut self.palette {
                    palette.selected = rows.get(next).map(|row| row.target.clone());
                    palette.scroll.scroll_to_item(next);
                }
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn result_row(
        &self,
        row: Row,
        selected: bool,
        query: &str,
        height: Pixels,
        compact: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let highlight = HighlightStyle {
            color: Some(theme.primary),
            font_weight: Some(FontWeight::SEMIBOLD),
            ..Default::default()
        };
        let ranges = match_ranges(query, &row.title);
        let label = StyledText::new(row.title.clone())
            .with_highlights(ranges.into_iter().map(|range| (range, highlight)));
        let id = row.target.element_id();
        let detail = match &row.target {
            Target::Builtin(command) if compact => command.shortcut(cx),
            _ => row.detail.clone(),
        };
        crate::hint(id, row.hint)
            .test_support()
            .role(Role::ListBoxOption)
            .aria_label(row.title)
            .aria_description(row.detail.clone())
            .aria_selected(selected)
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .h(height)
            .rounded_md()
            .text_sm()
            .cursor_pointer()
            .when(selected, |item| item.bg(theme.list_active))
            .when(!selected, |item| {
                item.hover(|style| style.bg(theme.list_hover))
            })
            .child(
                Icon::new(row.icon)
                    .small()
                    .flex_shrink_0()
                    .text_color(if selected {
                        theme.primary
                    } else {
                        theme.muted_foreground
                    }),
            )
            .child(div().min_w_0().flex_1().truncate().child(label))
            .children((!detail.is_empty()).then(|| {
                div()
                    .max_w(relative(if compact { 0.35 } else { 0.47 }))
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(detail)
            }))
            .on_click(
                cx.listener(move |view, _, window, cx| view.target(row.target.clone(), window, cx)),
            )
    }

    pub(super) fn palette_element(
        &self,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let palette = self.palette.as_ref()?;
        let rows = self.rows(cx);
        let selected = palette.selected_index(&rows);
        let theme = cx.theme();
        let size = window.viewport_size();
        let top = (size.height * 0.08).min(px(72.));
        let scale = window.rem_size();
        let compact = size.width.min(px(560.)) < scale * 24.;
        let row_height = (scale * 1.6).max(px(34.));
        let footer = size.height > px(230.).max(scale * 10.);
        let padding = scale * if footer { 6. } else { 4. } + px(22.);
        let visible_rows = ((size.height - top - padding) / row_height)
            .floor()
            .clamp(1., 9.);
        let height = row_height * visible_rows;
        let count = rows.len();
        let query = palette.query.trim().to_lowercase();
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .justify_center()
                .items_start()
                .pt(top)
                .px_2()
                .bg(rgba(0x00000055))
                .occlude()
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .capture_key_down(cx.listener(Self::palette_key))
                .on_action(cx.listener(|view, _: &crate::CloseWindow, window, cx| {
                    view.dismiss_palette(window, cx)
                }))
                .child(
                    div()
                        .id("command-palette")
                        .test_support()
                        .role(Role::Dialog)
                        .aria_label("Command palette")
                        .w(px(560.))
                        .max_w_full()
                        .min_w_0()
                        .rounded_lg()
                        .bg(theme.popover)
                        .text_color(theme.popover_foreground)
                        .border_1()
                        .border_color(theme.border)
                        .shadow_lg()
                        .on_mouse_down_out(cx.listener(|view, _, w, cx| {
                            view.dismiss_palette(w, cx);
                            cx.stop_propagation();
                        }))
                        .child(
                            div().p_2().border_b_1().border_color(theme.border).child(
                                Input::new(&self.palette_input)
                                    .appearance(false)
                                    .cleanable(true)
                                    .prefix(
                                        Icon::new(IconName::Search)
                                            .small()
                                            .text_color(theme.muted_foreground),
                                    ),
                            ),
                        )
                        .when(count == 0, |popup| {
                            popup.child(
                                div()
                                    .p_4()
                                    .text_sm()
                                    .text_center()
                                    .text_color(theme.muted_foreground)
                                    .child("No matching commands, panes, tabs or workspaces"),
                            )
                        })
                        .when(count > 0, |popup| {
                            popup.child(
                                div().p_1().child(
                                    div()
                                        .id("palette-list")
                                        .test_support()
                                        .role(Role::ListBox)
                                        .max_h(height)
                                        .overflow_y_scroll()
                                        .track_scroll(&palette.scroll)
                                        .children(rows.into_iter().enumerate().map(
                                            |(index, row)| {
                                                self.result_row(
                                                    row,
                                                    selected == Some(index),
                                                    &query,
                                                    row_height,
                                                    compact,
                                                    cx,
                                                )
                                            },
                                        ))
                                        .vertical_scrollbar(&palette.scroll),
                                ),
                            )
                        })
                        .when(footer, |popup| {
                            popup.child(
                                div()
                                    .flex()
                                    .gap_3()
                                    .items_center()
                                    .px_3()
                                    .py_2()
                                    .border_t_1()
                                    .border_color(theme.border)
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .when(count > 0, |footer| {
                                        footer.child(format!(
                                            "{} / {count}",
                                            selected.map_or(0, |i| i + 1)
                                        ))
                                    })
                                    .child(div().flex_1())
                                    .when(count > 0 && !compact, |footer| {
                                        footer.child("↑↓  Navigate").child("↵  Select")
                                    })
                                    .child("Esc  Close"),
                            )
                        }),
                )
                .into_any_element(),
        )
    }
}

fn promote_recent(rows: &mut [Row], history: &[String], key: impl Fn(&Target) -> Option<String>) {
    let mut next = 0;
    for recent in history {
        if let Some(position) = rows[next..]
            .iter()
            .position(|row| key(&row.target).as_ref() == Some(recent))
        {
            rows[next..=next + position].rotate_right(1);
            next += 1;
            if next == 5 {
                break;
            }
        }
    }
}

// Use offsets from the original text. Lowercasing can change its byte length.
fn match_ranges(query: &str, title: &str) -> Vec<std::ops::Range<usize>> {
    let mut chars = title.char_indices();
    let mut ranges = Vec::new();
    for wanted in query.chars().filter(|c| !c.is_whitespace()) {
        let Some((i, ch)) = chars.find(|(_, ch)| ch.to_lowercase().any(|c| c == wanted)) else {
            break;
        };
        ranges.push(i..i + ch.len_utf8());
    }
    ranges
}

// Keep actual titles ahead of matches in their context. A path is useful as
// a literal filter, but matching scattered letters across it creates noise.
fn rank(query: &str, title: &str, detail: &str, path: Option<&str>) -> Option<(u8, usize)> {
    if query.is_empty() {
        return Some((0, 0));
    }
    let title = title.to_lowercase();
    if title == query {
        return Some((0, 0));
    }
    if let Some(i) = title.find(query) {
        return Some((1, i));
    }
    if let Some(score) = fuzzy(query, &title) {
        return Some((2, score));
    }
    let visible = path
        .and_then(|path| detail.strip_suffix(path))
        .unwrap_or(detail);
    if let Some(score) = fuzzy(query, &format!("{title} {}", visible.to_lowercase())) {
        return Some((3, score));
    }
    path?.to_lowercase().find(query).map(|score| (4, score))
}

fn fuzzy(query: &str, value: &str) -> Option<usize> {
    let mut chars = value.chars().enumerate();
    let mut penalty = 0;
    for wanted in query.chars().filter(|c| !c.is_whitespace()) {
        penalty += chars.find(|(_, actual)| *actual == wanted)?.0;
    }
    Some(penalty)
}

#[cfg(test)]
mod tests {
    use super::{Builtin, LayoutAction, Origin, Palette, Row, Target, WorkspaceId};
    use tuty_protocol::TabId;
    #[test]
    fn highlights_use_original_unicode_byte_boundaries() {
        let title = "İş Привет 世界";
        let parts: Vec<_> = super::match_ranges("iпт界", title)
            .into_iter()
            .map(|r| &title[r])
            .collect();
        assert_eq!(parts, ["İ", "П", "т", "界"]);
    }

    #[test]
    fn search_prefers_titles_and_does_not_span_unrelated_path_fragments() {
        use super::rank;
        let path = Some("/private/tmp/tuty-interactions-t1lerz87/Juniper");
        assert!(rank("compiler", "Documentation", "Workspace", path).is_none());
        assert!(rank("juniper", "Documentation", "Workspace", path).is_some());
        assert!(rank("build orch", "Build", "Tab 1 · Orchard", path).is_some());
        let exact = rank("build", "Build", "Tab 1 · Orchard", None).unwrap();
        let loose = rank("build", "Background UI load", "User command", None).unwrap();
        assert!(exact < loose);
    }

    #[test]
    fn changing_titles_cannot_retarget_selection() {
        let workspace = WorkspaceId::new();
        let target = Target::Navigate(LayoutAction::ActivateTab {
            workspace,
            tab: TabId::new(),
        });
        let palette = Palette {
            origin: Origin {
                workspace: Some(workspace),
                scene: None,
                session: None,
                surface: None,
                tab: None,
            },
            mail_source: None,
            query: "shell".into(),
            selected: Some(target.clone()),
            scroll: gpui_kit::ScrollHandle::new(),
        };
        let row = |target| Row {
            title: "Shell".into(),
            detail: String::new(),
            hint: String::new(),
            icon: super::IconName::SquareTerminal,
            score: (0, 0),
            target,
        };
        let mut rows = vec![row(target), row(Target::Builtin(Builtin::NewTab))];
        assert_eq!(palette.selected_index(&rows), Some(0));
        let pressed = rows[0].target.element_id();
        rows.reverse();
        assert_ne!(pressed, rows[0].target.element_id());
        assert_eq!(pressed, rows[1].target.element_id());
        assert_eq!(palette.selected_index(&rows), Some(1));
        rows.pop();
        assert_eq!(palette.selected_index(&rows), None);
    }
}
