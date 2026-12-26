//! Candidate selection never creates a TerminalView or acquires its lease.
use super::{Placement, Source, WorkspaceView};
use crate::{settings, workspace::dashboard::preview};
use gpui_kit::{
    component::{
        ActiveTheme,
        input::{Input, InputState},
    },
    prelude::FluentBuilder,
    *,
};
use std::{collections::HashMap, path::PathBuf, sync::Arc, time::Duration};
use tuty_protocol::{Request, Response, SessionId, SessionInfo, Status};

// The helper publishes a Running placeholder before it can confirm a child.
fn selectable(session: &SessionInfo) -> bool {
    session.pid != 0 && session.status == Status::Running
}

pub(in crate::workspace) struct Picker {
    pub search: Entity<InputState>,
    placement: Placement,
    query: String,
    selected: Option<Source>,
    sessions: Option<HashMap<SessionId, PathBuf>>,
    sample: Option<Arc<preview::Sample>>,
    scroll: ScrollHandle,
    _read: Task<()>,
    _subscription: Subscription,
}

impl Picker {
    fn highlight(&mut self, source: Option<Source>) {
        if self.selected != source {
            self.selected = source;
            self.sample = None;
        }
    }
}

struct Row {
    source: Source,
    title: String,
    cwd: String,
}

impl WorkspaceView {
    fn candidates(&self, cx: &App) -> Vec<Row> {
        let (Some(picker), Some(layout), Some(scene)) =
            (&self.picker, &self.layout, self.scenes.current())
        else {
            return Vec::new();
        };
        let Some(sessions) = &picker.sessions else {
            return Vec::new();
        };
        let mut rows = Vec::new();
        for project in &layout.tree.workspaces {
            for tab in project.tabs() {
                for surface in tab.surfaces() {
                    let Some(session) = layout.surface(surface).and_then(|s| s.session) else {
                        continue;
                    };
                    let source = Source { surface, session };
                    let Some(cwd) = sessions.get(&session) else {
                        continue;
                    };
                    if !scene.accepts(picker.placement, source) {
                        continue;
                    }
                    let title = format!(
                        "{}  /  {}",
                        self.effective_workspace_name(project),
                        self.source_title(tab, source, cx)
                    );
                    let cwd = cwd.display().to_string();
                    let text = format!(
                        "{title} {} {cwd} {session}",
                        self.surface_title(tab, surface, cx)
                    )
                    .to_lowercase();
                    if picker
                        .query
                        .split_whitespace()
                        .all(|word| text.contains(word))
                    {
                        rows.push(Row { source, title, cwd });
                    }
                }
            }
        }
        rows
    }

    fn first_candidate(&mut self, cx: &mut Context<Self>) {
        let first = self.candidates(cx).first().map(|row| row.source);
        if let Some(picker) = &mut self.picker {
            picker.highlight(first);
            picker.scroll.scroll_to_top_of_item(0);
        }
        cx.notify();
    }

    pub(super) fn pick_source(
        &mut self,
        placement: Placement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.connected || self.navigation.is_some() {
            return;
        }
        let search = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Find a project, tab, directory or session")
        });
        let subscription = cx.observe(&search, |view, input, cx| {
            let query = input.read(cx).value().trim().to_lowercase();
            if let Some(picker) = &mut view.picker
                && query != picker.query
            {
                picker.query = query;
                view.first_candidate(cx);
            }
        });
        let path = self.socket.clone();
        let read =
            cx.spawn(async move |host, cx| {
                let Ok(mut client) = cx
                    .background_executor()
                    .spawn(async move { tuty_client::Client::connect(&path) })
                    .await
                else {
                    return;
                };
                loop {
                    let Ok(Some(target)) = host.update(cx, |v, _| {
                        let picker = v.picker.as_ref()?;
                        Some(picker.selected.map(|source| {
                            (source, picker.sample.as_ref().map(|s| s.frame.revision))
                        }))
                    }) else {
                        break;
                    };
                    let (next, sessions, sample) = cx
                        .background_executor()
                        .spawn(async move {
                            let sessions = match client.request(Request::List) {
                                Ok(Response::Sessions(items)) => Some(
                                    items
                                        .into_iter()
                                        .filter(selectable)
                                        .map(|s| (s.id, s.cwd))
                                        .collect::<HashMap<_, _>>(),
                                ),
                                _ => None,
                            };
                            let sample = target.and_then(|(s, revision)| {
                                sessions.as_ref()?.get(&s.session)?;
                                match client.request(Request::Preview {
                                    id: s.session,
                                    revision,
                                }) {
                                    Ok(Response::Preview(frame)) => {
                                        Some((s, Arc::new(preview::Sample::new(frame))))
                                    }
                                    _ => None,
                                }
                            });
                            (client, sessions, sample)
                        })
                        .await;
                    client = next;
                    if host
                        .update(cx, |v, cx| {
                            let Some(picker) = &mut v.picker else { return };
                            let initial = picker.sessions.is_none() && sessions.is_some();
                            if picker.sessions != sessions {
                                picker.sessions = sessions;
                                cx.notify();
                            }
                            if let Some((source, sample)) = sample
                                && picker.selected == Some(source)
                            {
                                picker.sample = Some(sample);
                                cx.notify();
                            }
                            if initial {
                                v.first_candidate(cx)
                            }
                        })
                        .is_err()
                    {
                        break;
                    }
                    cx.background_executor()
                        .timer(Duration::from_millis(if target.is_none() {
                            100
                        } else {
                            300
                        }))
                        .await;
                }
            });
        self.picker = Some(Picker {
            placement,
            search: search.clone(),
            query: String::new(),
            scroll: ScrollHandle::new(),
            selected: None,
            sessions: None,
            sample: None,
            _subscription: subscription,
            _read: read,
        });
        cx.focus_view(&search, window);
        cx.notify();
    }

    fn accept_source(&mut self, source: Source, window: &mut Window, cx: &mut Context<Self>) {
        if !self.connected || !self.candidates(cx).iter().any(|r| r.source == source) {
            return;
        }
        if let Some(picker) = &self.picker
            && let Some(scene) = self.scenes.current_mut()
            && scene.place(picker.placement, source)
        {
            self.picker = None;
            self.refresh_scene(window, cx);
        }
    }

    pub(in crate::workspace) fn picker_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(picker) = &self.picker else { return };
        match event.keystroke.key.as_str() {
            "escape" => {
                self.picker = None;
                self.restore_focus(window, cx);
                cx.notify()
            }
            "enter" => {
                if let Some(source) = picker.selected {
                    self.accept_source(source, window, cx)
                }
            }
            "up" | "down" => {
                let rows = self.candidates(cx);
                let current = rows
                    .iter()
                    .position(|row| Some(row.source) == picker.selected);
                if !rows.is_empty() {
                    let i = if event.keystroke.key == "up" {
                        (current.unwrap_or(0) + rows.len() - 1) % rows.len()
                    } else {
                        current.map_or(0, |i| (i + 1) % rows.len())
                    };
                    if let Some(picker) = &mut self.picker {
                        picker.highlight(Some(rows[i].source));
                        picker.scroll.scroll_to_item(i);
                        cx.notify();
                    }
                }
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    pub(in crate::workspace) fn picker_element(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let picker = self.picker.as_ref()?;
        let theme = cx.theme();
        let rows = self.candidates(cx);
        let sample = picker
            .sample
            .clone()
            .filter(|_| rows.iter().any(|row| Some(row.source) == picker.selected));
        let draw = preview::Renderer {
            colors: settings::colors(cx).clone(),
            family: theme.mono_font_family.clone(),
            base_size: theme.mono_font_size,
            symbol_fallback: settings::symbol_fallback(cx),
        };
        let list = div()
            .id("layout-candidates")
            .role(Role::ListBox)
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&picker.scroll)
            .children(rows.is_empty().then(|| {
                div()
                    .p_3()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(if picker.sessions.is_some() {
                        "No matching terminals"
                    } else {
                        "Loading terminals…"
                    })
            }))
            .children(rows.into_iter().map(|row| {
                let source = row.source;
                let selected = picker.selected == Some(source);
                let session = source.session.to_string();
                let label = format!("{} · {} · {}", row.title, row.cwd, session);
                crate::hint(format!("layout-option-{}", source.surface), label.clone())
                    .test_support()
                    .role(Role::ListBoxOption)
                    .aria_label(label)
                    .aria_selected(selected)
                    .cursor_pointer()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .when(selected, |d| d.bg(theme.list_active))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .items_center()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_sm()
                                    .child(row.title),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(session[..8].to_owned()),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .truncate()
                            .text_color(theme.muted_foreground)
                            .child(row.cwd),
                    )
                    .on_hover(cx.listener(move |v, hovered, _, cx| {
                        if *hovered
                            && let Some(picker) = &mut v.picker
                            && picker.selected != Some(source)
                        {
                            picker.highlight(Some(source));
                            cx.notify()
                        }
                    }))
                    .on_click(cx.listener(move |v, _, w, cx| v.accept_source(source, w, cx)))
            }));
        let thumbnail = div()
            .id("layout-preview")
            .test_support()
            .role(Role::Group)
            .aria_label(
                sample
                    .as_ref()
                    .map_or_else(SharedString::default, |s| s.description.clone()),
            )
            .w(relative(0.44))
            .h_full()
            .bg(settings::colors(cx).background_hsla())
            .rounded_md()
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| {
                        if let Some(s) = &sample {
                            draw.paint(s, bounds, window)
                        }
                    },
                )
                .size_full(),
            );
        Some(
            div()
                .absolute()
                .inset_0()
                .bg(rgba(0x00000055))
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .p_3()
                .child(
                    div()
                        .id("layout-picker")
                        .test_support()
                        .role(Role::Dialog)
                        .aria_label("Choose Terminal")
                        .w(px(760.))
                        .max_w_full()
                        .h(px(370.))
                        .max_h_full()
                        .flex()
                        .flex_col()
                        .p_2()
                        .gap_2()
                        .rounded_lg()
                        .shadow_lg()
                        .bg(theme.popover)
                        .text_color(theme.popover_foreground)
                        .border_1()
                        .border_color(theme.border)
                        .child(Input::new(&picker.search))
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .flex_1()
                                .min_h_0()
                                .child(list)
                                .child(thumbnail),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("↑ ↓  Select     Enter  Choose     Esc  Cancel"),
                        )
                        .on_mouse_down_out(cx.listener(|v, _, w, cx| {
                            v.picker = None;
                            v.restore_focus(w, cx);
                            cx.notify()
                        })),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{SessionId, SessionInfo, Status, selectable};

    #[test]
    fn only_confirmed_running_terminals_are_candidates() {
        let mut info = SessionInfo {
            id: SessionId::new(),
            pid: 0,
            cwd: Default::default(),
            title: String::new(),
            status: Status::Running,
        };
        assert!(!selectable(&info));
        info.pid = 42;
        assert!(selectable(&info));
        info.status = Status::Exited { code: 0 };
        assert!(!selectable(&info));
    }
}
