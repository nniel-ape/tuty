//! GPUI presentation of a repository snapshot. Only visible list rows build
//! elements. Commands and navigation go back through the owning Git entity.
use super::{
    Area, Git, Request, Row,
    writes::{CancelCommit, SubmitCommit},
};
use gpui_kit::{
    assets::IconName,
    base::Selectable,
    component::{
        ActiveTheme, Disableable, Icon, Sizable,
        button::{Button, ButtonVariants},
        diff::{Diff, DiffHoverHighlight, DiffMode},
        input::{Input, Textarea},
        menu::{ContextMenuExt, PopupMenu, PopupMenuItem},
        scroll::Scrollbar,
        tooltip::Tooltip,
    },
    prelude::FluentBuilder,
    *,
};
use std::ops::Range;
use tuty_extension::{Extension, Intent};

fn commit_menu(
    mut menu: PopupMenu,
    commit: &super::repository::Commit,
    git: &WeakEntity<Git>,
) -> PopupMenu {
    for (label, text) in [
        ("Copy Short Hash", commit.id[..8].to_owned()),
        ("Copy Full Hash", commit.id.clone()),
    ] {
        let git = git.clone();
        menu = menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
            let _ = git.update(cx, |view, cx| {
                view.history_copy = None;
                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
            });
        }));
    }
    let id = commit.id.clone();
    let git = git.clone();
    menu.item(
        PopupMenuItem::new("Copy Commit Message").on_click(move |_, _, cx| {
            let _ = git.update(cx, |view, cx| view.copy_commit_message(id.clone(), cx));
        }),
    )
}

fn group(area: &Area) -> &'static str {
    match area {
        Area::Conflict => "Conflicts",
        Area::Worktree => "Unstaged",
        Area::Index => "Staged",
        Area::Commit(_) => "Changed files",
    }
}

fn bar(cx: &App) -> Div {
    div()
        .h(px(32.))
        .w_full()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap_1()
        .px_1p5()
        .border_b_1()
        .border_color(cx.theme().border)
}

fn note(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .flex_1()
        .size_full()
        .flex()
        .justify_center()
        .items_center()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
}

impl Git {
    fn button(
        &self,
        id: &'static str,
        icon: IconName,
        label: &'static str,
        cx: &Context<Self>,
    ) -> Button {
        Button::new(id)
            .ghost()
            .xsmall()
            .icon(icon)
            .tooltip(label)
            .accessibility_label(label)
            .disabled(!self.available(id, cx))
            .on_click(
                cx.listener(move |view, _, window, cx| {
                    view.handle(Intent::Command(id), window, cx)
                }),
            )
    }

    fn header(&self, cx: &Context<Self>) -> Div {
        let theme = cx.theme();
        let branch = self.repo.as_ref().map_or_else(
            || "Git".into(),
            |repo| {
                repo.head.name.clone().unwrap_or_else(|| {
                    format!(
                        "Detached at {}",
                        repo.head.oid.as_ref().map_or("", |id| &id[..8])
                    )
                })
            },
        );
        let branch_name = self.repo.as_ref().and_then(|repo| repo.head.name.clone());
        let tooltip = self
            .repo
            .as_ref()
            .and_then(|repo| repo.head.upstream.as_ref())
            .map_or_else(
                || branch.clone(),
                |upstream| format!("{branch} · Upstream {upstream}"),
            );
        bar(cx)
            .bg(theme.sidebar)
            .child(
                self.button("files", IconName::PanelLeft, "Changed files  ⌘B", cx)
                    .selected(self.show_files()),
            )
            .child(
                Icon::new(IconName::GitBranch)
                    .small()
                    .text_color(theme.muted_foreground),
            )
            .child(
                div()
                    .id("git-branch")
                    .test_support()
                    .role(if branch_name.is_some() {
                        Role::Button
                    } else {
                        Role::Status
                    })
                    .text_sm()
                    .truncate()
                    .aria_label(branch.clone())
                    .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
                    .when_some(branch_name, |item, name| {
                        item.cursor_pointer()
                            .hover(|item| item.bg(theme.list_hover))
                            .on_click(move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(name.clone()))
                            })
                    })
                    .child(branch),
            )
            .when_some(self.repo.as_ref(), |d, repo| {
                let head = &repo.head;
                d.when(head.ahead != 0 || head.behind != 0, |d| {
                    d.child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .flex_shrink_0()
                            .child(format!("↑{}  ↓{}", head.ahead, head.behind)),
                    )
                })
            })
            .child(div().flex_1())
            .when_some(
                self.last_refresh
                    .filter(|_| self.width > 710. && self.pending.is_none()),
                |header, last| {
                    let minutes = last.elapsed().as_secs() / 60;
                    let label = if minutes == 0 {
                        "Updated just now".to_owned()
                    } else {
                        format!("Updated {minutes}m ago")
                    };
                    header.child(
                        div()
                            .id("git-last-refresh")
                            .test_support()
                            .role(Role::Status)
                            .aria_label(label.clone())
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(label),
                    )
                },
            )
            .when(self.pending.is_some() || self.navigation.is_some(), |d| {
                d.child(
                    div()
                        .id("git-loading")
                        .test_support()
                        .role(Role::Status)
                        .aria_label("Reading Git data")
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(if self.width > 590. {
                            "Refreshing…"
                        } else {
                            "…"
                        }),
                )
            })
            .child(if self.log.is_some() {
                self.button("history", IconName::FileDiff, "Working changes  ⌥⌘Y", cx)
                    .when(self.width > 450., |b| b.label("Changes"))
            } else {
                self.button(
                    "history",
                    IconName::GitCommitHorizontal,
                    "Commit history  ⌥⌘Y",
                    cx,
                )
                .when(self.width > 450., |b| b.label("History"))
            })
            .child(
                self.button(
                    "lazygit",
                    IconName::SquareTerminal,
                    "Open Lazygit in a new tab  ⌥⌘L",
                    cx,
                )
                .when(self.width > 500., |button| button.label("Lazygit")),
            )
            .child(self.button("refresh", IconName::RefreshCw, "Refresh repository  ⌘R", cx))
    }

    fn operations(&self, cx: &Context<Self>) -> Div {
        let action = |id, label| {
            Button::new(id)
                .xsmall()
                .label(label)
                .disabled(!self.available(id, cx))
                .on_click(cx.listener(move |view, _, window, cx| {
                    view.handle(Intent::Command(id), window, cx)
                }))
        };
        let target = self
            .repo
            .as_ref()
            .and_then(|repo| repo.push_target.as_ref());
        bar(cx)
            .when(self.width < 410., |row| {
                row.h_auto().min_h(px(32.)).flex_wrap().py_1()
            })
            .child(action("git-stage", "Stage"))
            .child(action("git-unstage", "Unstage"))
            .child(action("git-commit", "Commit…"))
            .children(
                [
                    ("git-fetch", "Fetch"),
                    ("git-pull", "Pull"),
                    ("git-push", "Push"),
                ]
                .map(|(id, label)| {
                    let hint = self.network_action_hint(id, cx);
                    div()
                        .id(format!("{id}-tooltip"))
                        .tooltip(move |window, cx| Tooltip::new(hint).build(window, cx))
                        .child(action(id, label))
                }),
            )
            .when_some(target, |row, target| {
                let label = format!("{}/{}", target.remote, target.branch);
                let full = self
                    .repo
                    .as_ref()
                    .and_then(|repo| repo.head.upstream.clone())
                    .unwrap_or_else(|| label.clone());
                row.child(
                    div()
                        .id("git-target")
                        .test_support()
                        .role(Role::Status)
                        .aria_label(label.clone())
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .tooltip(move |window, cx| Tooltip::new(full.clone()).build(window, cx))
                        .child(label),
                )
            })
    }

    fn commit_form(&self, cx: &Context<Self>) -> Option<Div> {
        if !self.commit_form_open() {
            return None;
        }
        let draft = self.draft.as_ref()?;
        let theme = cx.theme();
        let enabled = self.write_available("git-submit", cx);
        let busy = self.writing(cx);
        let length = draft.subject.read(cx).value().chars().count();
        let files = self.repo.as_ref().map_or(0, |repo| {
            repo.changes
                .iter()
                .filter(|file| file.area == Area::Index)
                .count()
        });
        Some(
            div()
                .flex()
                .flex_col()
                .flex_shrink_0()
                .w_full()
                .gap_1()
                .px_2()
                .py_1()
                .border_b_1()
                .border_color(theme.border)
                .key_context("GitCommitForm")
                .on_action(cx.listener(|view, _: &SubmitCommit, _, cx| view.submit_commit(cx)))
                .on_action(
                    cx.listener(|view, _: &CancelCommit, window, cx| {
                        view.cancel_commit(window, cx)
                    }),
                )
                .child(
                    div()
                        .id("git-message")
                        .test_support()
                        .role(Role::Group)
                        .aria_label("Commit message")
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div().flex_1().min_w_0().child(
                                Input::new(&draft.subject)
                                    .small()
                                    .disabled(busy)
                                    .aria_label("Commit subject"),
                            ),
                        )
                        .child(
                            div()
                                .id("git-subject-length")
                                .test_support()
                                .role(Role::Status)
                                .aria_label(format!("{length} / 72"))
                                .text_xs()
                                .text_color(if length > 72 {
                                    theme.warning
                                } else {
                                    theme.muted_foreground
                                })
                                .child(format!("{length} / 72")),
                        ),
                )
                .child(
                    Textarea::new(&draft.description)
                        .small()
                        .disabled(busy)
                        .aria_label("Commit description"),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(
                            div()
                                .id("git-staged-count")
                                .test_support()
                                .role(Role::Status)
                                .aria_label(if files == 1 {
                                    "1 staged file".to_owned()
                                } else {
                                    format!("{files} staged files")
                                })
                                .flex_1()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(if files == 1 {
                                    "1 staged file".to_owned()
                                } else {
                                    format!("{files} staged files")
                                }),
                        )
                        .child(
                            Button::new("git-cancel-commit")
                                .ghost()
                                .xsmall()
                                .label("Cancel")
                                .disabled(busy)
                                .on_click(cx.listener(|view, _, window, cx| {
                                    view.cancel_commit(window, cx)
                                })),
                        )
                        .child(
                            Button::new("git-submit")
                                .primary()
                                .xsmall()
                                .label("Commit staged ⌘↵")
                                .disabled(!enabled)
                                .on_click(cx.listener(|view, _, _, cx| view.submit_commit(cx))),
                        ),
                ),
        )
    }

    fn notice(
        &self,
        id: &'static str,
        message: &str,
        error: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let copy = message.to_owned();
        div()
            .id(id)
            .test_support()
            .role(Role::Status)
            .aria_label(message.to_owned())
            .flex()
            .items_start()
            .max_h(px(94.))
            .flex_shrink_0()
            .gap_2()
            .px_2()
            .py_1()
            .text_sm()
            .text_color(if error {
                theme.danger
            } else {
                theme.muted_foreground
            })
            .child(
                div()
                    .id(format!("{id}-message"))
                    .flex_1()
                    .min_w_0()
                    .max_h(px(84.))
                    .overflow_y_scroll()
                    .child(message.to_owned()),
            )
            .when(error, |row| {
                row.child(
                    Button::new(format!("{id}-copy"))
                        .ghost()
                        .xsmall()
                        .label("Copy")
                        .on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()))
                        }),
                )
                .child(
                    Button::new(format!("{id}-dismiss"))
                        .ghost()
                        .xsmall()
                        .label("Dismiss")
                        .on_click(cx.listener(move |view, _, _, cx| {
                            if id == "git-result" {
                                view.set_write_feedback(None, cx);
                            } else {
                                view.error = None;
                                cx.notify();
                            }
                        })),
                )
            })
            .into_any_element()
    }

    fn file_row(&self, row: usize, cx: &Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme();
        let base = div()
            .w_full()
            .h(px(26.))
            .flex()
            .items_center()
            .gap_1p5()
            .px_2()
            .text_sm();
        match self.rows.get(row)? {
            Row::Heading(area, count) => {
                let heading = area.clone();
                let group_area = area.clone();
                let action = match area {
                    Area::Worktree => Some(("git-stage-all", "Stage All", IconName::Plus)),
                    Area::Index => Some(("git-unstage-all", "Unstage All", IconName::Minus)),
                    _ => None,
                };
                let collapsed = self.change_collapsed(area);
                Some(
                    base.text_xs()
                        .text_color(theme.muted_foreground)
                        .child(
                            div()
                                .id(("git-group", row))
                                .test_support()
                                .role(Role::Button)
                                .aria_label(group(area))
                                .flex()
                                .items_center()
                                .gap_1()
                                .flex_1()
                                .h_full()
                                .cursor_pointer()
                                .when(self.log.is_none(), |row| {
                                    row.child(
                                        Icon::new(if collapsed {
                                            IconName::ChevronRight
                                        } else {
                                            IconName::ChevronDown
                                        })
                                        .xsmall(),
                                    )
                                    .on_click(cx.listener(
                                        move |view, _, _, cx| {
                                            view.toggle_change_group(heading.clone(), cx)
                                        },
                                    ))
                                })
                                .child(group(area))
                                .child(count.to_string()),
                        )
                        .when_some(action, |row, (id, label, icon)| {
                            row.child(
                                Button::new(id)
                                    .ghost()
                                    .xsmall()
                                    .icon(icon)
                                    .tooltip(label)
                                    .accessibility_label(label)
                                    .disabled(
                                        collapsed
                                            || !self.can_write_changes(cx)
                                            || self.sections.deferred_diff,
                                    )
                                    .on_click(cx.listener(move |view, _, window, cx| {
                                        let files = view.group_changes(&group_area);
                                        view.apply_changes(group_area.clone(), files, window, cx);
                                    })),
                            )
                        })
                        .into_any_element(),
                )
            }
            Row::Change(index) => {
                let index = *index;
                let file = self.changes().get(index)?;
                let preview = Some(index) == self.selected;
                let active = if self.log.is_some() {
                    preview
                } else {
                    self.change_row_selected(index, file)
                };
                let counts = self
                    .log
                    .is_none()
                    .then(|| {
                        self.change_list
                            .counts
                            .get(&super::changes::Key::from(file))
                    })
                    .flatten();
                let file_for_action = file.clone();
                let file_menu = file.clone();
                let path = self.repo.as_ref().map(|repo| repo.root.join(&file.path));
                let absolute = path.as_ref().map(|path| path.display().to_string());
                let menu_editor = cx.weak_entity();
                let action = match file.area {
                    Area::Worktree => Some((
                        "git-stage-row",
                        format!("Stage {}", file.path.display()),
                        IconName::Plus,
                    )),
                    Area::Index => Some((
                        "git-unstage-row",
                        format!("Unstage {}", file.path.display()),
                        IconName::Minus,
                    )),
                    _ => None,
                };
                let color = match file.kind {
                    'A' | '?' => theme.success,
                    'D' | 'U' => theme.danger,
                    'M' => theme.warning,
                    _ => theme.info,
                };
                let name = file.path.file_name()?.to_string_lossy().to_string();
                let parent = file.path.parent().filter(|p| !p.as_os_str().is_empty());
                let label = format!("{} · {}", group(&file.area), file.path.display());
                Some(
                    base.id(("git-file", index))
                        .test_support()
                        .role(Role::Button)
                        .aria_label(label)
                        .aria_selected(active)
                        .cursor_pointer()
                        .when(active, |d| d.bg(theme.sidebar_accent))
                        .when(preview && !active, |d| {
                            d.border_l_2().border_color(theme.primary)
                        })
                        .hover(|d| d.bg(theme.list_hover))
                        .child(
                            div()
                                .text_xs()
                                .w(px(13.))
                                .flex_shrink_0()
                                .text_color(color)
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(file.kind.to_string()),
                        )
                        .child(
                            div()
                                .truncate()
                                .min_w_0()
                                .when(parent.is_none(), |d| d.flex_1())
                                .child(name),
                        )
                        .tooltip({
                            let path = file.path.display().to_string();
                            move |w, cx| Tooltip::new(path.clone()).build(w, cx)
                        })
                        .when_some(parent, |d, path| {
                            d.child(
                                div()
                                    .truncate()
                                    .flex_1()
                                    .min_w_0()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(path.display().to_string()),
                            )
                        })
                        .when_some(counts, |row, counts| {
                            row.child(
                                div()
                                    .text_xs()
                                    .flex_shrink_0()
                                    .text_color(theme.muted_foreground)
                                    .child(format!("+{} −{}", counts.added, counts.removed)),
                            )
                        })
                        .when_some(action, |row, (id, label, icon)| {
                            row.child(
                                Button::new((id, index))
                                    .ghost()
                                    .xsmall()
                                    .icon(icon)
                                    .tooltip(label.clone())
                                    .accessibility_label(label)
                                    .disabled(
                                        !self.can_write_changes(cx) || self.sections.deferred_diff,
                                    )
                                    .on_click(cx.listener(move |view, _, window, cx| {
                                        cx.stop_propagation();
                                        view.apply_changes(
                                            file_for_action.area.clone(),
                                            vec![file_for_action.clone()],
                                            window,
                                            cx,
                                        );
                                    })),
                            )
                        })
                        .on_click(cx.listener(move |view, event: &ClickEvent, window, cx| {
                            view.click_change_row(index, event, window, cx);
                        }))
                        .context_menu(move |menu, _, _| {
                            let file = file_menu.clone();
                            let editor = menu_editor.clone();
                            let path = path.clone();
                            let absolute = absolute.clone();
                            let label = if matches!(file.area, Area::Commit(_)) {
                                "Open Working File in Editor"
                            } else {
                                "Open in Editor"
                            };
                            menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
                                let _ = editor.update(cx, |view, cx| {
                                    if let Some(index) =
                                        view.changes().iter().position(|change| *change == file)
                                    {
                                        view.open_file(index, None, cx);
                                    }
                                });
                            }))
                            .separator()
                            .item(PopupMenuItem::new("Copy Path").on_click(move |_, _, cx| {
                                if let Some(path) = absolute.clone() {
                                    cx.write_to_clipboard(ClipboardItem::new_string(path));
                                }
                            }))
                            .item(
                                PopupMenuItem::new("Reveal in Finder").on_click(move |_, _, cx| {
                                    if let Some(path) = path.clone() {
                                        cx.background_executor()
                                            .spawn(async move {
                                                #[cfg(target_os = "macos")]
                                                let _ = std::process::Command::new("/usr/bin/open")
                                                    .arg("-R")
                                                    .arg(path)
                                                    .status();
                                            })
                                            .detach();
                                    }
                                }),
                            )
                        })
                        .into_any_element(),
                )
            }
        }
    }

    fn commit_row(&self, index: usize, cx: &Context<Self>) -> Option<AnyElement> {
        let log = self.log.as_ref()?;
        let commit = log.history.commits.get(index)?;
        let theme = cx.theme();
        let selected = log.selected == index;
        let subject = if commit.subject.is_empty() {
            "(no subject)"
        } else {
            &commit.subject
        };
        let menu = commit.clone();
        let menu_git = cx.weak_entity();
        let title = subject.to_owned();
        let refs = commit.refs.clone();
        let tooltip = if refs.is_empty() {
            title.clone()
        } else {
            format!("{title}\n{refs}")
        };
        Some(
            div()
                .id(("git-commit", index))
                .w_full()
                .test_support()
                .role(Role::Button)
                .aria_selected(selected)
                .aria_label(format!("{} · {subject}", &commit.id[..8]))
                .h(px(46.))
                .px_2()
                .flex()
                .flex_col()
                .justify_center()
                .cursor_pointer()
                .when(selected, |d| d.bg(theme.sidebar_accent))
                .hover(|d| d.bg(theme.list_hover))
                .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
                .child(
                    div()
                        .flex()
                        .gap_1()
                        .items_center()
                        .child(div().flex_1().min_w_0().text_sm().truncate().child(title))
                        .when_some(
                            refs.split(", ").next().filter(|label| !label.is_empty()),
                            |row, label| {
                                row.child(
                                    div()
                                        .max_w(px(95.))
                                        .truncate()
                                        .rounded_sm()
                                        .px_1()
                                        .text_xs()
                                        .text_color(theme.info)
                                        .bg(theme.list_active)
                                        .child(label.to_owned()),
                                )
                            },
                        ),
                )
                .child(
                    div()
                        .flex()
                        .gap_1p5()
                        .items_center()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(
                            div()
                                .text_color(theme.info)
                                .child(commit.id[..8].to_owned()),
                        )
                        .child(div().flex_1().truncate().child(commit.author.clone()))
                        .child(commit.date.clone()),
                )
                .on_click(cx.listener(move |view, _, window, cx| {
                    if !view.loading(Request::Refresh) {
                        view.focus.focus(window, cx);
                        view.select_commit(index, cx);
                    }
                }))
                .context_menu(move |menu_view, _, _| commit_menu(menu_view, &menu, &menu_git))
                .into_any_element(),
        )
    }

    fn file_list(&self, cx: &Context<Self>) -> Div {
        let theme = cx.theme();
        div()
            .flex()
            .flex_col()
            .h_full()
            .min_h_0()
            .when(self.width >= 590., |d| {
                let width = if self.log.is_some() {
                    (self.width * 0.33).clamp(240., 360.)
                } else {
                    (self.width * 0.25).clamp(195., 295.)
                };
                d.w(px(width)).flex_shrink_0()
            })
            .when(self.width < 590., |d| d.flex_1().min_w_0())
            .border_r_1()
            .border_color(theme.border)
            .bg(theme.sidebar)
            .when_some(self.log.as_ref(), |d, log| {
                let count = log.history.commits.len();
                d.child(
                    bar(cx)
                        .pl_2()
                        .text_sm()
                        .child("History")
                        .child(div().flex_1())
                        .when(log.history.more && log.limit < 10_000, |d| {
                            d.child(
                                Button::new("git-older")
                                    .ghost()
                                    .xsmall()
                                    .label("Load older")
                                    .disabled(self.loading(Request::Refresh))
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        view.refresh_list(
                                            Some(
                                                (view.log.as_ref().map_or(200, |log| log.limit)
                                                    + 200)
                                                    .min(10_000),
                                            ),
                                            cx,
                                        );
                                    })),
                            )
                        }),
                )
                .child(
                    div().p_1().child(
                        Input::new(&self.history_filter)
                            .small()
                            .aria_label("Search commit history"),
                    ),
                )
                .child(
                    uniform_list(
                        "git-commits",
                        count,
                        cx.processor(|view, range: Range<usize>, _, cx| {
                            range.filter_map(|row| view.commit_row(row, cx)).collect()
                        }),
                    )
                    .track_scroll(&self.commits)
                    .w_full()
                    .h(relative(0.47))
                    .min_h_0(),
                )
                .child(div().h(px(1.)).bg(theme.border))
            })
            .when(self.log.is_none(), |d| {
                d.child(
                    bar(cx)
                        .pl_2()
                        .text_sm()
                        .child(
                            Icon::new(IconName::FileDiff)
                                .small()
                                .text_color(theme.muted_foreground),
                        )
                        .child("Changes")
                        .when(!self.change_list.counts.is_empty(), |bar| {
                            let added: usize = self
                                .change_list
                                .counts
                                .values()
                                .map(|count| count.added)
                                .sum();
                            let removed: usize = self
                                .change_list
                                .counts
                                .values()
                                .map(|count| count.removed)
                                .sum();
                            bar.child(div().flex_1()).child(
                                div()
                                    .pr_2()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(format!("+{added} −{removed}")),
                            )
                        }),
                )
                .child(
                    div().p_1().child(
                        Input::new(&self.change_list.filter)
                            .small()
                            .aria_label("Filter changed files"),
                    ),
                )
            })
            .child(
                uniform_list(
                    "git-files",
                    self.rows.len(),
                    cx.processor(|view, range: Range<usize>, _, cx| {
                        range.filter_map(|row| view.file_row(row, cx)).collect()
                    }),
                )
                .track_scroll(&self.files)
                .flex_1()
                .min_h_0(),
            )
    }
}

impl Git {
    fn patch_bar(&self, cx: &Context<Self>) -> Div {
        let theme = cx.theme();
        let title = self
            .current()
            .map(|file| {
                let path = file.path.display();
                if let Some(old) = &file.original {
                    format!("{} → {path}", old.display())
                } else {
                    path.to_string()
                }
            })
            .unwrap_or_default();
        let split = self.mode == DiffMode::Split;
        let wide = self.width > 735. || (!self.show_files() && self.width > 490.);
        bar(cx)
            .child(
                div()
                    .id("git-path")
                    .test_support()
                    .role(Role::Status)
                    .aria_label(title.clone())
                    .text_sm()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(title),
            )
            .when_some(self.current(), |d, change| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(group(&change.area)),
                )
            })
            .when_some(
                self.selected
                    .and_then(|index| self.sections.entries.get(index))
                    .and_then(|section| section.preview.as_ref()),
                |d, preview| {
                    let files = &preview.files;
                    let adds = files.iter().map(|file| file.additions()).sum::<usize>();
                    let deletes = files.iter().map(|file| file.deletions()).sum::<usize>();
                    d.when(wide && adds != 0, |d| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(theme.success)
                                .child(format!("+{adds}")),
                        )
                    })
                    .when(wide && deletes != 0, |d| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(theme.danger)
                                .child(format!("−{deletes}")),
                        )
                    })
                },
            )
            .when(wide, |d| {
                d.child(self.button("previous", IconName::ChevronUp, "Previous change  ⇧F7", cx))
                    .child(self.button("next", IconName::ChevronDown, "Next change  F7", cx))
            })
            .child(
                Button::new("git-full")
                    .ghost()
                    .xsmall()
                    .icon(IconName::UnfoldVertical)
                    .tooltip("Show full file")
                    .accessibility_label("Show full file")
                    .selected(self.full)
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.full = !view.full;
                        view.load_patch(cx);
                    })),
            )
            .child(
                Button::new("git-wrap")
                    .ghost()
                    .xsmall()
                    .icon(IconName::TextWrap)
                    .tooltip("Wrap long lines")
                    .accessibility_label("Wrap long lines")
                    .selected(self.wrap)
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.wrap = !view.wrap;
                        cx.notify();
                    })),
            )
            .child(
                self.button("mode", IconName::Columns2, "Split diff  ⇧⌘D", cx)
                    .selected(split),
            )
            .child(self.button(
                "open",
                IconName::ExternalLink,
                if self.log.is_some() {
                    "Open working file  ⌘↩"
                } else {
                    "Open in editor  ⌘↩"
                },
                cx,
            ))
    }

    fn patch(&self, cx: &Context<Self>) -> Div {
        let mut pane = div()
            .min_w_0()
            .min_h_0()
            .flex_1()
            .flex()
            .flex_col()
            .overflow_hidden();
        if let Some(log) = &self.log
            && let Some(commit) = log.history.commits.get(log.selected)
            && let Some(details) = &log.details
        {
            let theme = cx.theme();
            let menu = commit.clone();
            let menu_git = cx.weak_entity();
            pane = pane.child(
                div()
                    .id(("git-message", log.selected))
                    .test_support()
                    .role(Role::Status)
                    .aria_label(details.message.clone())
                    .max_h(px(100.))
                    .flex_shrink_0()
                    .overflow_y_scroll()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(theme.border)
                    .text_sm()
                    .child(details.message.clone())
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .flex()
                            .items_center()
                            .flex_wrap()
                            .gap_2()
                            .child(format!(
                                "{}   {}   {}",
                                &commit.id[..8],
                                commit.author,
                                commit.date
                            ))
                            .children(
                                commit
                                    .refs
                                    .split(", ")
                                    .filter(|label| !label.is_empty())
                                    .map(|label| {
                                        div()
                                            .rounded_sm()
                                            .px_1()
                                            .text_color(theme.info)
                                            .bg(theme.list_active)
                                            .child(label.to_owned())
                                    }),
                            ),
                    )
                    .context_menu(move |menu_view, _, _| commit_menu(menu_view, &menu, &menu_git)),
            );
        }
        if self.selected.is_none() {
            let label = if self.loading(Request::Details) {
                "Reading commit…"
            } else if let Some(log) = &self.log
                && log.history.commits.is_empty()
            {
                if self.history_filter.read(cx).value().trim().is_empty() {
                    "No commits yet"
                } else {
                    "No matching commits"
                }
            } else if self.log.is_some() {
                "No changed files"
            } else {
                "Select a file to review"
            };
            return pane.child(note(label, cx));
        }
        pane = pane.child(self.patch_bar(cx));
        if self.current_has_draft() {
            pane = pane.child(
                div()
                    .id("git-editor-draft")
                    .test_support()
                    .role(Role::Status)
                    .aria_label("Editor has unsaved edits")
                    .px_2()
                    .py_1()
                    .text_xs()
                    .text_color(cx.theme().warning)
                    .child("Editor has unsaved edits"),
            );
        }
        let Some(diff) = &self.diff else {
            return pane.child(note(
                if self.loading(Request::Patch) {
                    "Loading changes…"
                } else if self.error.is_some() {
                    "Could not load the diff"
                } else {
                    "No changes in this file"
                },
                cx,
            ));
        };
        let git = cx.weak_entity();
        let line_target = git.clone();
        let notices = git.clone();
        let element = Diff::new(diff)
            .size_full()
            .soft_wrap(self.wrap)
            .hover_highlight(DiffHoverHighlight::LineNumber)
            .on_line_click(move |position, event, _, cx| {
                if event.modifiers().platform || event.click_count() == 2 {
                    let _ = line_target.update(cx, |view, cx| {
                        if let Some(index) = view.sections.index(position.path().as_str()) {
                            view.open_file(index, Some((position.side(), position.line())), cx);
                        }
                    });
                }
            })
            .notice(move |document, _, cx| {
                let entity = notices.upgrade()?;
                let view = entity.read(cx);
                let section = view
                    .sections
                    .entries
                    .get(view.sections.index(document.path().as_str())?)?;
                match &section.preview {
                    None => Some(note("Loading diff…", cx)),
                    Some(preview) if preview.files.is_empty() => Some(note(
                        preview
                            .error
                            .as_deref()
                            .unwrap_or("No changes in this file")
                            .to_owned(),
                        cx,
                    )),
                    _ => None,
                }
            })
            .render_header(move |document, _, cx| {
                let Some(entity) = git.upgrade() else {
                    return div().into_any_element();
                };
                let view = entity.read(cx);
                let Some(index) = view.sections.index(document.path().as_str()) else {
                    return div().into_any_element();
                };
                let section = &view.sections.entries[index];
                let key = section.key;
                let title = section.change.original.as_ref().map_or_else(
                    || section.change.path.display().to_string(),
                    |old| format!("{} → {}", old.display(), section.change.path.display()),
                );
                let area = group(&section.change.area);
                let absolute = view
                    .repo
                    .as_ref()
                    .map(|repo| repo.root.join(&section.change.path))
                    .unwrap_or_else(|| section.change.path.clone())
                    .display()
                    .to_string();
                let copy = absolute.clone();
                let conflict = section.change.area == Area::Conflict;
                let label = format!("{area} · {title}");
                let git = git.clone();
                let id = ("git-section", key);
                div()
                    .on_children_prepainted(move |children, window, cx| {
                        if let Some(bounds) = children.first() {
                            let viewport = window.content_mask().bounds;
                            if bounds.bottom() > viewport.top() && bounds.top() < viewport.bottom()
                            {
                                let offset = bounds.top() - viewport.top();
                                let first = offset >= px(0.) && offset < px(18.);
                                // The header occupies at least one row at this size.
                                let capacity =
                                    (f32::from(viewport.size.height) / 24.).ceil() as usize;
                                let git = git.clone();
                                window.defer(cx, move |_, cx| {
                                    let _ = git.update(cx, |view, cx| {
                                        view.visible_section(key, first, capacity, cx)
                                    });
                                });
                            }
                        }
                    })
                    .id(id)
                    .test_support()
                    .role(Role::Status)
                    .aria_label(label)
                    .flex()
                    .items_center()
                    .gap_2()
                    .min_w_0()
                    .tooltip(move |window, cx| Tooltip::new(absolute.clone()).build(window, cx))
                    .context_menu(move |menu, _, _| {
                        let copy = copy.clone();
                        menu.item(PopupMenuItem::new("Copy Path").on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                        }))
                    })
                    .child(div().text_xs().flex_shrink_0().child(area))
                    .child(div().text_sm().truncate().child(title))
                    .when(conflict, |d| {
                        d.child(div().text_xs().truncate().child("Resolution preview only"))
                    })
                    .into_any_element()
            });
        let git = cx.weak_entity();
        pane = pane.child(
            div()
                .id("git-diff")
                .test_support()
                .role(Role::Group)
                .aria_label("Diff")
                .flex_1()
                .min_h_0()
                .min_w_0()
                .relative()
                .overflow_hidden()
                .child(element)
                .child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, (), window, _| {
                            // The Kit consumes scrollbar presses in bubble phase.
                            // Observe the press in capture without taking the pointer.
                            window.on_mouse_event(move |event: &MouseDownEvent, phase, _, cx| {
                                if phase.capture()
                                    && event.button == MouseButton::Left
                                    && bounds.contains(&event.position)
                                    && event.position.x >= bounds.right() - Scrollbar::width()
                                {
                                    let _ = git.update(cx, |view, _| {
                                        view.sections.restore_anchor = None;
                                        view.sections.follow_scroll = true;
                                    });
                                }
                            });
                        },
                    )
                    .absolute()
                    .inset_0(),
                ),
        );
        pane
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus.is_focused(window) || self.loading(Request::Refresh) {
            return;
        }
        if let Some(log) = &self.log
            && event.keystroke.modifiers == Modifiers::alt()
        {
            match event.keystroke.key.as_str() {
                "up" if log.selected > 0 => self.select_commit(log.selected - 1, cx),
                "down" if log.selected + 1 < log.history.commits.len() => {
                    self.select_commit(log.selected + 1, cx)
                }
                _ => return,
            }
            cx.stop_propagation();
            return;
        }
        if event.keystroke.modifiers != Modifiers::default() {
            return;
        }
        let current = self.selected.unwrap_or_default();
        let sidebar = self.show_files();
        match event.keystroke.key.as_str() {
            "up" | "down" => {
                let forward = event.keystroke.key == "down";
                let next = if sidebar {
                    self.adjacent_visible_row(forward)
                } else if forward {
                    (current + 1 < self.changes().len()).then_some(current + 1)
                } else {
                    current.checked_sub(1)
                };
                if let Some(index) = next {
                    self.reset_change_selection(Some(index));
                    self.select(index, cx);
                }
            }
            "enter" if sidebar && !self.row_is_visible(current) => return,
            "enter" if sidebar && self.width < 590. => {
                self.sidebar = Some(false);
                cx.notify();
            }
            "enter" => self.open(None, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn content(&self, cx: &Context<Self>) -> Div {
        let body = div().min_h_0().min_w_0().flex().flex_1().overflow_hidden();
        if self.repo.is_none() {
            if self.loading(Request::Refresh) {
                return body.child(note("Reading repository…", cx));
            }
            return body.child(
                note("Open a workspace inside a Git working tree", cx)
                    .flex_col()
                    .gap_2()
                    .text_center()
                    .child(
                        Button::new("git-retry")
                            .small()
                            .outline()
                            .label("Refresh Repository")
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.handle(Intent::Command("refresh"), window, cx)
                            })),
                    ),
            );
        }
        if self.log.is_none() && self.changes().is_empty() {
            return body.child(
                note("Working tree clean", cx).flex_col().gap_2().child(
                    Button::new("git-view-history")
                        .small()
                        .outline()
                        .label("View Commit History")
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.handle(Intent::Command("history"), window, cx)
                        })),
                ),
            );
        }
        let files = self.show_files();
        body.when(files, |d| d.child(self.file_list(cx)))
            .when(!files || self.width >= 590., |d| d.child(self.patch(cx)))
    }
}

impl Render for Git {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let git = cx.weak_entity();
        let width = self.width;
        let theme = cx.theme();
        div()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(theme.background)
            .text_color(theme.foreground)
            .on_children_prepainted(move |children, window, cx| {
                let Some(bounds) = children.first() else {
                    return;
                };
                let actual = f32::from(bounds.size.width).round();
                if actual > 0. && actual != width {
                    let git = git.clone();
                    window.defer(cx, move |_, cx| {
                        let _ = git.update(cx, |view, cx| {
                            view.width = actual;
                            cx.notify();
                        });
                    });
                }
            })
            .id("git")
            .test_support()
            .role(Role::Group)
            .aria_label("Git")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .child(self.header(cx))
            .when(self.repo.is_some() && self.log.is_none(), |d| {
                d.child(self.operations(cx)).children(self.commit_form(cx))
            })
            .when_some(
                self.writing_label(cx).or_else(|| {
                    self.change_list
                        .preparing
                        .is_some()
                        .then_some("Preparing Stage…")
                }),
                |view, label| {
                    view.child(
                        div()
                            .id("git-writing")
                            .test_support()
                            .role(Role::Status)
                            .aria_label(label)
                            .px_2()
                            .text_xs()
                            .child(label),
                    )
                },
            )
            .when_some(self.write_feedback.as_ref(), |d, (error, message)| {
                d.child(self.notice("git-result", message, *error, cx))
            })
            .when_some(self.error.as_ref(), |d, error| {
                d.child(self.notice("git-error", error, true, cx))
            })
            .child(self.content(cx))
            .when_some(self.repo.as_ref(), |d, repo| {
                d.child(
                    div()
                        .h(px(23.))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .border_t_1()
                        .border_color(theme.border)
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(div().flex_1().truncate().child(
                            if self.current().is_some_and(|c| c.area == Area::Conflict) {
                                "Conflict preview · Accept only changes this view".into()
                            } else if self.log.is_some() {
                                "⌥↑ / ⌥↓  Commits       ↑ / ↓  Files".into()
                            } else {
                                repo.root.display().to_string()
                            },
                        ))
                        .when(
                            self.width > 570.
                                && self.log.is_none()
                                && self.available("open", cx)
                                && self.diff.as_ref().is_some_and(|state| {
                                    state
                                        .read(cx)
                                        .files()
                                        .iter()
                                        .any(|file| file.source_lines().next().is_some())
                                }),
                            |d| d.child("⌘-click a line to open in Editor"),
                        ),
                )
            })
    }
}
