use super::{Builtin, LayoutAction, Request, WorkspaceView};
use crate::settings::OpenSettings;
use gpui_kit::{
    base::Selectable,
    component::{
        ActiveTheme, Disableable, Icon, IconName,
        button::{Button, ButtonVariants},
    },
    prelude::FluentBuilder,
    *,
};
use tuty_protocol::{Tab, Workspace};

impl WorkspaceView {
    pub(super) fn sidebar(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let active = self.active().map(|workspace| workspace.id);
        div()
            .w(px(224.))
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .bg(theme.sidebar)
            .border_r_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .min_h(px(42.))
                    .px_3()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Workspaces"),
                    )
                    .child(
                        Button::new("open-project")
                            .icon(IconName::Plus)
                            .accessibility_label("Open project")
                            .tooltip("Open project")
                            .ghost()
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.perform(Builtin::OpenProject, window, cx)
                            })),
                    ),
            )
            .child(
                div()
                    .id("workspace-list")
                    .min_h_0()
                    .flex_1()
                    .overflow_y_scroll()
                    .p_2()
                    .children(
                        self.layout
                            .iter()
                            .flat_map(|layout| &layout.tree.workspaces)
                            .map(|item| self.workspace_branch(item, active == Some(item.id), cx)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .p_2()
                    .border_t_1()
                    .border_color(theme.border)
                    .child(
                        Button::new("open-palette")
                            .label(format!("Commands  {}", self.custom.palette_label))
                            .ghost()
                            .on_click(|_, window, cx| {
                                window.dispatch_action(Box::new(super::OpenPalette), cx)
                            }),
                    )
                    .child(
                        Button::new("open-settings")
                            .label("Settings")
                            .tooltip("Settings  ⌘,")
                            .ghost()
                            .on_click(|_, window, cx| {
                                window.dispatch_action(Box::new(OpenSettings), cx)
                            }),
                    ),
            )
    }

    fn workspace_branch(
        &self,
        item: &Workspace,
        active: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let workspace = item.id;
        let expanded = self.expanded.contains(&workspace);
        div()
            .mb_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .rounded_md()
                    .min_w_0()
                    .when(active, |row| row.bg(theme.accent))
                    .child(
                        Button::new(format!("expand-{workspace}"))
                            .icon(if expanded {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .accessibility_label(if expanded {
                                "Collapse workspace"
                            } else {
                                "Expand workspace"
                            })
                            .tooltip(if expanded {
                                "Collapse workspace"
                            } else {
                                "Expand workspace"
                            })
                            .ghost()
                            .on_click(cx.listener(move |view, _, _, cx| {
                                if !view.expanded.remove(&workspace) {
                                    view.expanded.insert(workspace);
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        div().flex_1().min_w_0().child(
                            Button::new(format!("workspace-{workspace}"))
                                .w_full()
                                .justify_start()
                                .px_1()
                                .ghost()
                                .accessibility_label(item.name.clone())
                                .tooltip(item.root.display().to_string())
                                .child(
                                    div()
                                        .w_full()
                                        .min_w_0()
                                        .truncate()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(item.name.clone()),
                                )
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    view.expanded.insert(workspace);
                                    view.navigate(
                                        Request::Layout(LayoutAction::ActivateWorkspace {
                                            workspace,
                                        }),
                                        window,
                                        cx,
                                    );
                                })),
                        ),
                    )
                    .children(active.then(|| {
                        Button::new("new-terminal-tab")
                            .icon(IconName::Plus)
                            .accessibility_label("New terminal tab")
                            .tooltip("New terminal tab  ⌘T")
                            .ghost()
                            .disabled(!self.connected)
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.perform(Builtin::NewTab, window, cx);
                            }))
                    })),
            )
            .child(
                div()
                    .pl_7()
                    .pr_2()
                    .children(self.workspace_activity(item, cx)),
            )
            .children(expanded.then(|| {
                div()
                    .id(format!("workspace-tabs-{workspace}"))
                    .role(Role::Group)
                    .aria_label(format!("{} tabs", item.name))
                    .ml(px(17.))
                    .my_1()
                    .pl_2()
                    .border_l_1()
                    .border_color(theme.border)
                    .children(item.tabs.iter().map(|tab| {
                        let id = tab.id;
                        let selected =
                            active && !item.overlay_visible && item.active_tab == Some(id);
                        Button::new(format!("tab-{id}"))
                            .w_full()
                            .justify_start()
                            .ghost()
                            .selected(selected)
                            .aria_selected(selected)
                            .accessibility_label(tab.name.clone())
                            .tooltip(tab.name.clone())
                            .child(
                                div()
                                    .flex()
                                    .w_full()
                                    .gap_2()
                                    .items_center()
                                    .min_w_0()
                                    .child(Icon::new(IconName::SquareTerminal).flex_shrink_0())
                                    .child(div().min_w_0().truncate().child(tab.name.clone())),
                            )
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.navigate(
                                    Request::Layout(LayoutAction::ActivateTab {
                                        workspace,
                                        tab: id,
                                    }),
                                    window,
                                    cx,
                                );
                            }))
                    }))
            }))
    }

    fn workspace_activity(&self, workspace: &Workspace, cx: &Context<Self>) -> Vec<AnyElement> {
        let Some(layout) = &self.layout else {
            return Vec::new();
        };
        workspace
            .tabs()
            .flat_map(Tab::surfaces)
            .filter_map(|surface| {
                let session = layout.surface(surface)?.session?;
                let activity = layout.activity.get(&session)?;
                let message = activity
                    .notification
                    .as_ref()
                    .or(activity.status.as_ref())
                    .cloned();
                if message.is_none() && activity.progress.is_none() {
                    return None;
                }
                let theme = cx.theme();
                Some(
                    div()
                        .flex()
                        .gap_1()
                        .items_center()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .min_w_0()
                        .children(message.map(|message| div().truncate().child(message)))
                        .children(
                            activity
                                .progress
                                .map(|percent| div().flex_shrink_0().child(format!("{percent}%"))),
                        )
                        .into_any_element(),
                )
            })
            .collect()
    }
}
