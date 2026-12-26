//! Page navigation and search share the same rows as the visible form.
use super::*;

pub(super) const PAGES: [&str; 11] = [
    "General",
    "Appearance",
    "Interface",
    "Extension Bar",
    "Workspaces",
    "Extensions",
    "Dashboard",
    "Terminal",
    "Keybindings",
    "Automation",
    "Agents",
];

#[derive(Clone, Copy)]
pub(super) struct Setting {
    pub label: &'static str,
    help: &'static str,
}

pub(super) fn setting(label: &'static str, help: &'static str) -> Setting {
    Setting { label, help }
}

impl Setting {
    pub fn id(self) -> String {
        self.label.to_ascii_lowercase().replace(' ', "-")
    }

    pub fn row(self, field: impl IntoElement) -> Row {
        Row {
            setting: Some(self),
            text: format!("{} {}", self.label, self.help),
            field: field.into_any_element(),
            extra: None,
            click: None,
            reset: None,
        }
    }
}

type LabelClick = Box<dyn Fn(&mut Window, &mut App)>;

#[derive(IntoElement)]
pub(super) struct Row {
    setting: Option<Setting>,
    text: String,
    field: AnyElement,
    extra: Option<AnyElement>,
    click: Option<LabelClick>,
    reset: Option<AnyElement>,
}

pub(super) enum ResetTarget {
    Default,
    Project,
    Shortcut(&'static str),
}

impl Row {
    pub fn note(text: &str, field: impl IntoElement) -> Self {
        Self {
            setting: None,
            text: text.into(),
            field: field.into_any_element(),
            extra: None,
            click: None,
            reset: None,
        }
    }

    pub fn preference<T: Clone + PartialEq + 'static>(
        self,
        panel: &Panel,
        field: Field<T>,
        cx: &Context<Panel>,
    ) -> Self {
        let default = (field.get)(&panel.defaults);
        if (field.get)(&panel.store.read(cx).appearance) == default {
            return self;
        }
        let default = default.clone();
        self.reset_with(ResetTarget::Default, cx, move |prefs| {
            *(field.edit)(prefs) = default.clone()
        })
    }

    pub fn reset_with(
        mut self,
        target: ResetTarget,
        cx: &Context<Panel>,
        edit: impl Fn(&mut Appearance) + 'static,
    ) -> Self {
        let Some(option) = self.setting else {
            return self;
        };
        let id = match target {
            ResetTarget::Default => format!("reset-{}", option.id()),
            ResetTarget::Project => format!("inherit-{}", option.id()),
            ResetTarget::Shortcut(key) => format!("reset-shortcut-{key}"),
        };
        let label = if matches!(target, ResetTarget::Project) {
            format!("Remove {} override and inherit", option.label)
        } else {
            format!("Reset {} to default", option.label)
        };
        let panel = cx.weak_entity();
        let reset = std::rc::Rc::new(move |window: &mut Window, cx: &mut App| {
            let _ = panel.update(cx, |panel, cx| {
                panel.cancel_recording();
                panel
                    .store
                    .update(cx, |store, cx| store.change(window, cx, &edit));
                panel.sync_selects(window, cx);
                // The reset button disappears. Keep keyboard input in Settings.
                panel.search.read(cx).focus_handle(cx).focus(window, cx);
            });
        });
        let keyboard_reset = reset.clone();
        self.reset = Some(
            crate::hint(format!("hint-{id}"), label.clone())
                // Return normally confirms the surrounding dialog.
                .on_action(move |_: &gpui_kit::base::actions::Confirm, window, cx| {
                    keyboard_reset(window, cx);
                })
                .child(
                    Button::new(id)
                        .small()
                        .ghost()
                        .label("↺")
                        .accessibility_label(label)
                        .on_click(move |_, window, cx| reset(window, cx)),
                )
                .into_any_element(),
        );
        self
    }

    pub fn keywords(mut self, text: &str) -> Self {
        self.text.push(' ');
        self.text.push_str(text);
        self
    }

    pub fn append(mut self, extra: impl IntoElement) -> Self {
        self.extra = Some(extra.into_any_element());
        self
    }

    pub fn on_label(mut self, click: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.click = Some(Box::new(click));
        self
    }
}

impl RenderOnce for Row {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let base = div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap_2()
            .py_3()
            .border_t_1()
            .border_color(theme.border);
        let Some(option) = self.setting else {
            return base.child(self.field);
        };
        let sidebar = if compact(window) {
            px(0.)
        } else {
            sidebar_width(window) + px(36.)
        };
        let stacked = window.viewport_size().width.min(px(1112.)) - sidebar
            < px(80.) + window.rem_size() * 32.;
        let caption = div()
            .id(format!("help-{}", option.id()))
            .test_support()
            .role(Role::Label)
            .aria_label(option.label)
            .aria_description(option.help)
            .min_w_0()
            .flex_1()
            .flex()
            .flex_col()
            .gap_1()
            .child(div().font_weight(FontWeight::MEDIUM).child(option.label))
            .when(!option.help.is_empty(), |d| {
                d.child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(option.help),
                )
            })
            .when_some(self.click, |d, click| {
                d.cursor_pointer()
                    .hover(|s| s.text_color(theme.link))
                    .on_click(move |_, w, cx| click(w, cx))
            });
        base.child(
            div()
                .flex()
                .when(stacked, |d| d.flex_col().gap_2())
                .when(!stacked, |d| d.items_center().justify_between().gap_5())
                .child(
                    div()
                        .flex()
                        .min_w_0()
                        .items_center()
                        .gap_1()
                        .when(!stacked, |d| d.flex_1())
                        .child(caption)
                        .children(self.reset),
                )
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .when(stacked, |d| d.w_full())
                        .when(!stacked, |d| d.w(relative(0.45)))
                        .child(self.field),
                ),
        )
        .children(self.extra)
    }
}

pub(super) struct Group {
    name: &'static str,
    rows: Vec<Row>,
}

pub(super) fn group(name: &'static str) -> Group {
    Group {
        name,
        rows: Vec::new(),
    }
}

impl Group {
    pub fn child(mut self, row: Row) -> Self {
        self.rows.push(row);
        self
    }

    pub fn children(mut self, rows: impl IntoIterator<Item = Row>) -> Self {
        self.rows.extend(rows);
        self
    }
    fn render(self, cx: &App) -> Div {
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .child(
                div()
                    .pb_2()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.name),
            )
            .children(self.rows)
    }
}

pub(super) fn choice_button(id: impl Into<ElementId>, label: &str, selected: bool) -> Button {
    Button::new(id)
        .small()
        .accessibility_label(label.to_owned())
        .label(if selected {
            format!("✓ {label}")
        } else {
            label.to_owned()
        })
        .selected(selected)
        .aria_selected(selected)
}

fn sidebar_width(window: &Window) -> Pixels {
    (window.rem_size() * 13.).clamp(px(215.), px(360.))
}

pub(super) fn compact(window: &Window) -> bool {
    window.viewport_size().width < sidebar_width(window) + (window.rem_size() * 22.).max(px(480.))
}

fn matches(query: &str, page: &str, group: &str, text: &str) -> bool {
    let candidate = format!("{page} {group} {text}").to_lowercase();
    query
        .split_whitespace()
        .all(|word| candidate.contains(word))
}

impl Panel {
    pub(super) fn cancel_recording(&mut self) {
        self.recording_shortcut = None;
        self.shortcut_error = None;
    }

    fn confirm_reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel_recording();
        let cancel = cx.focus_handle();
        let initial_focus = cancel.clone();
        let confirm = cx.focus_handle();
        let panel = cx.weak_entity();
        window.open_dialog(cx, move |dialog, _, _| {
            let panel = panel.clone();
            let reset = move |window: &mut Window, cx: &mut App| {
                let _ = panel.update(cx, |panel, cx| panel.reset(window, cx));
            };
            let keyboard_reset = reset.clone();
            let focus = confirm.clone();
            dialog
                .title("Reset all settings?")
                .width(px(420.))
                .centered()
                .close_button(false)
                .overlay_closable(false)
                .entrance(gpui_kit::component::dialog::DialogEntrance::None)
                // Return is a dialog action, even when a footer button has focus.
                .on_ok(move |_, window, cx| {
                    if focus.is_focused(window) {
                        keyboard_reset(window, cx);
                    }
                    true
                })
                .child(
                    "Restore defaults in every section, including appearance and shortcuts, \
                        and remove all personal project overrides. This cannot be undone.",
                )
                .footer(
                    div()
                        .flex()
                        .flex_wrap()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("cancel-reset")
                                .label("Cancel")
                                .track_focus(&cancel)
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("confirm-reset")
                                .label("Reset All")
                                .track_focus(&confirm)
                                .danger()
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    reset(window, cx);
                                }),
                        ),
                )
        });
        initial_focus.focus(window, cx);
    }

    fn navigate(
        &mut self,
        page: usize,
        section: Option<&'static str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cancel_recording();
        self.page = page;
        self.subsection = section;
        self.expanded = true;
        self.browsing = false;
        if page == 10 && section.is_none() && !self.agent_busy {
            self.check_agents(agents::HookAction::Check, cx)
        }
        if compact(window) {
            self.search.read(cx).focus_handle(cx).focus(window, cx)
        } else {
            self.pages[page].focus(window, cx)
        }
        cx.notify();
    }

    fn keys(
        &mut self,
        event: &KeyDownEvent,
        visible: &[usize],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.recording_shortcut.is_some() {
            self.record_shortcut(event, window, cx);
            cx.stop_propagation();
            return;
        }
        let stroke = &event.keystroke;
        let search = self.search.read(cx).focus_handle(cx);
        let typing = search.is_focused(window);
        let sidebar = self.pages.iter().any(|f| f.is_focused(window));
        match stroke.key.as_str() {
            "f" if stroke.modifiers.platform => {
                search.focus(window, cx);
                self.search
                    .update(cx, |field, cx| field.select_all(window, cx));
            }
            "up" | "down" if (typing || sidebar) && !visible.is_empty() => {
                let len = visible.len();
                let i = visible.iter().position(|&i| i == self.page).unwrap_or(0);
                let next = visible[(i + if stroke.key == "up" { len - 1 } else { 1 }) % len];
                self.navigate(next, None, window, cx);
                self.expanded = false;
                if typing {
                    search.focus(window, cx)
                }
            }
            "right" | "left" if sidebar => {
                self.subsection = None;
                self.expanded = stroke.key == "right";
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn sidebar(
        &self,
        visible: &[usize],
        groups: &[Group],
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let narrow = compact(window);
        div()
            .id("settings-navigation")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_1()
            .children(visible.iter().map(|&i| {
                let selected = self.page == i;
                let expanded =
                    selected && self.expanded && groups.len() > 1 && self.query.is_empty();
                let label = PAGES[i];
                let disclosure = matches!(i, 0 | 1 | 2 | 5 | 7 | 8 | 10) && self.query.is_empty();
                div()
                    .flex()
                    .flex_col()
                    .flex_shrink_0()
                    .gap_1()
                    .child(
                        Button::new(label)
                            .w_full()
                            .ghost()
                            .track_focus(&self.pages[i])
                            .tab_stop(selected || narrow)
                            .accessibility_label(label)
                            .selected(selected)
                            .aria_selected(selected)
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(div().w(px(14.)).when(disclosure, |d| {
                                        d.child(if expanded { "⌄" } else { "›" })
                                    }))
                                    .child(label),
                            )
                            .on_click(cx.listener(move |panel, _, w, cx| {
                                let expand = !expanded || panel.subsection.is_some();
                                panel.navigate(i, None, w, cx);
                                panel.expanded = expand;
                            })),
                    )
                    .when(expanded, |d| {
                        d.children(groups.iter().map(|group| {
                            let name = group.name;
                            let active = self.subsection == Some(name);
                            div().pl_4().child(
                                Button::new(format!("section-{name}"))
                                    .w_full()
                                    .small()
                                    .ghost()
                                    .accessibility_label(name)
                                    .selected(active)
                                    .aria_selected(active)
                                    .child(div().w_full().truncate().child(name))
                                    .on_click(cx.listener(move |p, _, w, cx| {
                                        p.navigate(i, Some(name), w, cx)
                                    })),
                            )
                        }))
                    })
            }))
            .overflow_y_scrollbar()
    }
}

impl Render for Panel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        fit_controls(window, cx);
        let narrow = compact(window);
        let searching = !self.query.is_empty();
        let mut visible = Vec::new();
        let mut groups = Vec::new();
        if searching {
            for (i, label) in PAGES.iter().enumerate() {
                let mut results = self.groups(i, cx);
                for group in &mut results {
                    group
                        .rows
                        .retain(|row| matches(&self.query, label, group.name, &row.text));
                }
                results.retain(|g| !g.rows.is_empty());
                if !results.is_empty() {
                    if visible.is_empty() || i == self.page {
                        groups = results;
                    }
                    visible.push(i);
                }
            }
            if !visible.contains(&self.page)
                && let Some(&first) = visible.first()
            {
                self.page = first;
            }
        } else {
            visible.extend(0..PAGES.len());
            groups = self.groups(self.page, cx);
        }
        if self.page == 10
            && !groups.is_empty()
            && matches!(self.installation, agents::Installation::Unknown)
            && !self.agent_busy
            && self.agent_error.is_none()
        {
            self.check_agents(agents::HookAction::Check, cx);
        }
        let theme = cx.theme();
        let search = Input::new(&self.search)
            .id("settings-search")
            .cleanable(true);
        if !narrow {
            self.browsing = false;
        }
        let browsing = self.browsing;
        let sidebar = self.sidebar(&visible, &groups, window, cx);
        let empty = visible.is_empty();
        let result_hint = if searching && visible.len() > 1 {
            let index = visible
                .iter()
                .position(|&i| i == self.page)
                .unwrap_or_default();
            Some(format!("Section {} of {}   ↑ ↓", index + 1, visible.len()))
        } else {
            None
        };
        let heading = if empty {
            "No matching settings"
        } else {
            PAGES[self.page]
        };
        let search_box = div()
            .min_w_0()
            .flex_1()
            .on_action(cx.listener(
                move |panel, _: &gpui_kit::base::actions::Confirm, window, cx| {
                    if !empty {
                        panel.navigate(panel.page, None, window, cx);
                        if narrow {
                            window.focus_next(cx);
                        }
                    }
                },
            ))
            .child(search);
        let body = div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_4()
            .when(!narrow, |d| d.px_5())
            .when(narrow, |d| d.pr(px(16.)))
            .py_2()
            .child(
                div()
                    .text_xl()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(heading),
            )
            .when(empty, |d| {
                d.child(
                    div()
                        .id("settings-empty")
                        .test_support()
                        .role(Role::Status)
                        .aria_label(heading)
                        .text_color(theme.muted_foreground)
                        .child("Try another word or clear the search."),
                )
            })
            .children(
                groups
                    .into_iter()
                    .filter(|g| self.subsection.is_none_or(|name| name == g.name))
                    .map(|g| g.render(cx)),
            )
            .overflow_y_scrollbar()
            .id(format!(
                "settings-page-{}-{}-{}",
                self.page,
                self.subsection.unwrap_or_default(),
                searching
            ));
        div()
            .id("appearance-settings")
            .test_support()
            .role(Role::Group)
            .aria_label("Settings")
            .capture_key_down(
                cx.listener(move |p, e: &KeyDownEvent, w, cx| p.keys(e, &visible, w, cx)),
            )
            .on_action(|_: &crate::CloseWindow, window, cx| {
                window.dispatch_action(Box::new(gpui_kit::base::actions::Cancel), cx)
            })
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .when(narrow, |d| d.flex_col())
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .when(!narrow, |d| {
                                d.w(sidebar_width(window))
                                    .p_2()
                                    .bg(theme.sidebar)
                                    .border_r_1()
                                    .border_color(theme.border)
                            })
                            .when(browsing, |d| d.flex_1().min_h_0())
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .when(narrow, |d| {
                                        d.child(
                                            Button::new("settings-sections")
                                                .outline()
                                                .icon(IconName::PanelLeft)
                                                .accessibility_label("Browse sections")
                                                .selected(browsing)
                                                .on_click(cx.listener(|p, _, _, cx| {
                                                    p.browsing = !p.browsing;
                                                    cx.notify();
                                                })),
                                        )
                                    })
                                    .child(search_box),
                            )
                            .when_some(result_hint, |d, hint| {
                                d.child(
                                    div()
                                        .text_sm()
                                        .text_color(theme.muted_foreground)
                                        .child(hint),
                                )
                            })
                            .when(!narrow || browsing, |d| d.child(sidebar)),
                    )
                    .when(!browsing, |d| d.child(body)),
            )
            .children(
                self.store
                    .read(cx)
                    .error
                    .as_ref()
                    .map(|e| div().text_color(theme.danger).child(e.clone())),
            )
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .pt_2()
                    .border_t_1()
                    .border_color(theme.border)
                    .child(
                        Button::new("reset-appearance")
                            .label("Reset All…")
                            .tooltip("Restore defaults across all settings pages")
                            .outline()
                            .on_click(cx.listener(|p, _, w, cx| p.confirm_reset(w, cx))),
                    )
                    .child(
                        Button::new("done-appearance")
                            .label("Done")
                            .tooltip("Close Settings  Esc")
                            .primary()
                            .on_click(|_, w, cx| {
                                w.dispatch_action(Box::new(gpui_kit::base::actions::Cancel), cx)
                            }),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::matches;
    #[test]
    fn search_combines_page_group_label_and_description() {
        assert!(matches(
            "general mouse paste shift",
            "General",
            "Mouse",
            "Right-click pastes Hold Shift"
        ));
        assert!(!matches(
            "terminal blink",
            "General",
            "Mouse",
            "Terminal history"
        ));
    }
}
