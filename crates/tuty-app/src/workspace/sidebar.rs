use super::{Builtin, LayoutAction, Request, TabDrag, WorkspaceView};
use crate::settings;
use gpui_kit::assets::IconName;
use gpui_kit::{
    base::Selectable,
    component::{
        ActiveTheme, Icon, Sizable,
        button::{Button, ButtonVariants},
    },
    prelude::FluentBuilder,
    *,
};
use tuty_protocol::{Placement, Tab, Workspace};

impl WorkspaceView {
    pub(super) fn sidebar(&self, viewport: Pixels, cx: &Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let active = self.active().map(|workspace| workspace.id);
        let opts = &settings::current(cx).interface;
        div()
            .relative()
            .w(px(self.sidebar_width).min(viewport - px(200.)))
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .bg(theme.sidebar)
            .border_r_1()
            .border_color(theme.border)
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
                    .items_center()
                    .gap_1()
                    .p_1()
                    .border_t_1()
                    .border_color(theme.border)
                    .children(opts.new_workspace.then(|| {
                        self.tool(
                            "open-project",
                            IconName::FolderPlus,
                            "Open project  ⌘O",
                            Builtin::OpenProject,
                            cx,
                        )
                    }))
                    .children(opts.new_tab.then(|| {
                        self.tool(
                            "new-tab",
                            IconName::Plus,
                            "New terminal tab  ⌘T",
                            Builtin::NewTab,
                            cx,
                        )
                    }))
                    .child(div().flex_1())
                    .children(opts.palette.then(|| {
                        crate::hint(
                            "hint-palette",
                            format!("Commands  {}", self.custom.palette_label),
                        )
                        .child(
                            Button::new("open-palette")
                                .small()
                                .icon(Icon::new(IconName::Command))
                                .accessibility_label(format!(
                                    "Commands  {}",
                                    self.custom.palette_label
                                ))
                                .ghost()
                                .on_click(|_, window, cx| {
                                    window.dispatch_action(Box::new(super::OpenPalette), cx)
                                }),
                        )
                    }))
                    .child(self.tool(
                        "open-settings",
                        IconName::Settings,
                        "Settings  ⌘,",
                        Builtin::Settings,
                        cx,
                    )),
            )
            .child(
                div()
                    .id("sidebar-divider")
                    .absolute()
                    .right_0()
                    .top_0()
                    .bottom_0()
                    .w(px(4.))
                    .cursor_col_resize()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|view, _, _, cx| {
                            view.resizing = true;
                            cx.notify();
                            cx.stop_propagation();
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
        let prefs = settings::current(cx);
        let opts = &prefs.interface;
        let style = &prefs.appearance;
        let height = px(f32::from(style.row_height.max(style.sidebar_size + 6)));
        let font = px(f32::from(style.sidebar_size));
        let expanded = self.expanded.contains(&workspace);
        div()
            .mb_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .rounded_md()
                    .group(format!("workspace-row-{workspace}"))
                    .min_w_0()
                    .child(
                        crate::hint(
                            format!("hint-expand-{workspace}"),
                            if expanded {
                                "Collapse workspace"
                            } else {
                                "Expand workspace"
                            },
                        )
                        .child(
                            Button::new(format!("expand-{workspace}"))
                                .small()
                                .icon(Icon::new(if expanded {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                }))
                                .accessibility_label(if expanded {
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
                        ),
                    )
                    .child(
                        crate::hint(
                            format!("hint-workspace-{workspace}"),
                            item.root.display().to_string(),
                        )
                        .flex_1()
                        .min_w_0()
                        .child(
                            Button::new(format!("workspace-{workspace}"))
                                .small()
                                .h(height)
                                .when(opts.workspace_icons, |b| {
                                    b.icon(Icon::new(IconName::LayoutGrid))
                                })
                                .w_full()
                                .justify_start()
                                .px_1()
                                .ghost()
                                .accessibility_label(item.name.clone())
                                .child(
                                    div()
                                        .w_full()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(font)
                                        .font_weight(if style.bold {
                                            FontWeight::SEMIBOLD
                                        } else {
                                            FontWeight::NORMAL
                                        })
                                        .child(item.name.clone()),
                                )
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    if active
                                        && settings::current(cx).general.click_to_expand
                                        && view.expanded.remove(&workspace)
                                    {
                                        cx.notify();
                                        return;
                                    }
                                    if !active || settings::current(cx).general.click_to_expand {
                                        view.expanded.insert(workspace);
                                    }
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
                    .children(opts.new_tab.then(|| {
                        crate::hint(format!("hint-new-tab-{workspace}"), "New terminal tab")
                            .invisible()
                            .group_hover(format!("workspace-row-{workspace}"), |this| {
                                this.visible()
                            })
                            .child(
                                Button::new(format!("new-tab-{workspace}"))
                                    .small()
                                    .ghost()
                                    .icon(Icon::new(IconName::Plus))
                                    .accessibility_label("New terminal tab")
                                    .on_click(cx.listener(move |view, _, window, cx| {
                                        view.launch_in(workspace, Placement::Tab, window, cx);
                                    })),
                            )
                    })),
            )
            .child(div().pl_7().pr_2().when(opts.activity, |d| {
                d.children(self.workspace_activity(item, cx))
            }))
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
                        let title = self.tab_title(tab, cx);
                        self.tab_drag_source(
                            TabDrag {
                                workspace,
                                tab: id,
                                overlay: false,
                            },
                            title.clone(),
                            cx,
                        )
                        .child(
                            crate::hint(format!("hint-tab-{id}"), title.clone())
                                .w_full()
                                .child(
                                    Button::new(format!("tab-{id}"))
                                        .small()
                                        .h(height)
                                        .w_full()
                                        .justify_start()
                                        .ghost()
                                        .selected(selected)
                                        .aria_selected(selected)
                                        .accessibility_label(title.clone())
                                        .child(
                                            div()
                                                .flex()
                                                .w_full()
                                                .gap_2()
                                                .items_center()
                                                .min_w_0()
                                                .children(opts.session_icons.then(|| {
                                                    Icon::new(if tab.right.is_some() {
                                                        IconName::Columns2
                                                    } else {
                                                        IconName::SquareTerminal
                                                    })
                                                    .flex_shrink_0()
                                                }))
                                                .child(
                                                    div()
                                                        .min_w_0()
                                                        .truncate()
                                                        .text_size(font)
                                                        .child(title.clone()),
                                                ),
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
                                        })),
                                ),
                        )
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
