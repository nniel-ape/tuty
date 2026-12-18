use super::WorkspaceView;
use gpui_kit::{
    component::{ActiveTheme, input::Input},
    prelude::FluentBuilder,
    *,
};
use tuty_protocol::{LayoutAction, SessionId, SurfaceId, TabId, WorkspaceId};

#[derive(Clone, Copy)]
pub(super) enum Builtin {
    Settings,
    OpenProject,
    CloseProject,
    NewTab,
    NewOverlay,
    SplitRight,
    ToggleOverlay,
    NextWorkspace,
    NextTab,
    NextPane,
    MoveToTab,
    MoveToOverlay,
    MoveLeft,
    MoveRight,
    RenameTab,
    ClosePane,
    Terminate,
    Reconnect,
}
const COMMANDS: &[(Builtin, &str, &str)] = &[
    (Builtin::Settings, "Settings", "⌘,"),
    (Builtin::OpenProject, "Open project folder", "⌘O"),
    (Builtin::CloseProject, "Close empty workspace", ""),
    (Builtin::NewTab, "New terminal tab", "⌘T"),
    (Builtin::NewOverlay, "New overlay terminal", ""),
    (Builtin::SplitRight, "Split right", "⌘D"),
    (Builtin::ToggleOverlay, "Toggle workspace overlay", "⇧⌘J"),
    (Builtin::NextWorkspace, "Next workspace", "⌥⌘↓"),
    (Builtin::NextTab, "Next tab", "⌥⌘→"),
    (Builtin::NextPane, "Switch split pane", "⌥⌘↑"),
    (Builtin::MoveToTab, "Move terminal to new tab", ""),
    (Builtin::MoveToOverlay, "Move terminal to overlay", ""),
    (Builtin::MoveLeft, "Move terminal to left pane", ""),
    (Builtin::MoveRight, "Move terminal to right pane", ""),
    (Builtin::RenameTab, "Rename tab", ""),
    (Builtin::ClosePane, "Detach and close pane", ""),
    (Builtin::Terminate, "Terminate session", ""),
    (Builtin::Reconnect, "Reconnect", ""),
];

#[derive(Clone)]
pub(super) enum Target {
    Builtin(Builtin),
    Navigate(LayoutAction),
    User { workspace: WorkspaceId, id: String },
}
struct Row {
    title: String,
    detail: String,
    target: Target,
    score: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Origin {
    workspace: Option<WorkspaceId>,
    tab: Option<TabId>,
    surface: Option<SurfaceId>,
    session: Option<SessionId>,
}

pub(super) struct Palette {
    pub origin: Origin,
    pub query: SharedString,
    pub selected: usize,
    rename: Option<TabId>,
}

impl WorkspaceView {
    pub(super) fn origin(&self) -> Origin {
        let workspace = self.active();
        let surface = workspace.and_then(|item| item.focused());
        Origin {
            workspace: workspace.map(|item| item.id),
            tab: workspace
                .and_then(|item| item.visible_tab())
                .map(|tab| tab.id),
            surface,
            session: surface.and_then(|id| self.layout.as_ref()?.surface(id)?.session),
        }
    }

    pub(super) fn show_palette(
        &mut self,
        rename: Option<(TabId, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let query = rename
            .as_ref()
            .map_or_else(String::new, |(_, name)| name.clone());
        self.palette_input
            .update(cx, |input, cx| input.set_value(query.clone(), window, cx));
        self.palette = Some(Palette {
            origin: self.origin(),
            query: query.into(),
            selected: 0,
            rename: rename.map(|(id, _)| id),
        });
        cx.focus_view(&self.palette_input, window);
        cx.notify();
    }

    fn available(&self, command: Builtin) -> bool {
        if matches!(command, Builtin::Reconnect | Builtin::Settings) {
            return true;
        }
        if matches!(command, Builtin::OpenProject) {
            return self.connected;
        }
        let Some(workspace) = self.active().filter(|_| self.connected) else {
            return false;
        };
        let tab = workspace.visible_tab();
        match command {
            Builtin::CloseProject => workspace.tabs.is_empty() && workspace.overlay.is_empty(),
            Builtin::SplitRight => {
                !workspace.overlay_visible && tab.is_some_and(|tab| tab.right.is_none())
            }
            Builtin::NextWorkspace => self
                .layout
                .as_ref()
                .is_some_and(|layout| layout.tree.workspaces.len() > 1),
            Builtin::NextTab => {
                if workspace.overlay_visible {
                    workspace.overlay.len() > 1
                } else {
                    workspace.tabs.len() > 1
                }
            }
            Builtin::NextPane => tab.is_some_and(|tab| tab.right.is_some()),
            Builtin::MoveToOverlay => !workspace.overlay_visible && tab.is_some(),
            Builtin::MoveToTab => {
                tab.is_some_and(|tab| workspace.overlay_visible || tab.right.is_some())
            }
            Builtin::MoveLeft | Builtin::MoveRight => {
                let Some(main) = workspace
                    .tabs
                    .iter()
                    .find(|tab| Some(tab.id) == workspace.active_tab)
                else {
                    return false;
                };
                if workspace.overlay_visible {
                    tab.is_some() && main.right.is_none()
                } else {
                    let desired = if matches!(command, Builtin::MoveLeft) {
                        Some(main.left)
                    } else {
                        main.right
                    };
                    main.right.is_some() && Some(main.focus) != desired
                }
            }
            Builtin::RenameTab | Builtin::ClosePane => tab.is_some(),
            Builtin::Terminate => workspace
                .focused()
                .and_then(|id| self.panes.get(&id))
                .is_some(),
            _ => true,
        }
    }

    fn rows(&self) -> Vec<Row> {
        let Some(palette) = &self.palette else {
            return Vec::new();
        };
        if palette.rename.is_some() {
            return Vec::new();
        }
        let query = palette.query.to_lowercase();
        let mut rows = Vec::new();
        let mut add = |title: &str, detail: String, target| {
            let haystack = format!("{title} {detail}").to_lowercase();
            if let Some(score) = fuzzy(&query, &haystack) {
                rows.push(Row {
                    title: title.into(),
                    detail,
                    target,
                    score,
                });
            }
        };
        for &(builtin, label, keys) in COMMANDS {
            if self.available(builtin) {
                add(
                    label,
                    if keys.is_empty() {
                        "Command".into()
                    } else {
                        format!("Command  ·  {keys}")
                    },
                    Target::Builtin(builtin),
                );
            }
        }
        if let Some(workspace) = palette.origin.workspace.filter(|id| {
            self.connected
                && self
                    .layout
                    .as_ref()
                    .is_some_and(|layout| layout.tree.workspace(*id).is_some())
        }) {
            for (command, binding) in &self.custom.items {
                let detail = command
                    .shortcut
                    .as_ref()
                    .filter(|_| binding.is_some())
                    .map_or_else(
                        || "User command".into(),
                        |key| format!("User command  ·  {key}"),
                    );
                add(
                    &command.title,
                    detail,
                    Target::User {
                        workspace,
                        id: command.id.clone(),
                    },
                );
            }
        }
        if let Some(layout) = self.layout.as_ref().filter(|_| self.connected) {
            for workspace in &layout.tree.workspaces {
                add(
                    &workspace.name,
                    format!("Workspace  ·  {}", workspace.root.display()),
                    Target::Navigate(LayoutAction::ActivateWorkspace {
                        workspace: workspace.id,
                    }),
                );
                for tab in workspace.tabs() {
                    let kind = if workspace.overlay.iter().any(|item| item.id == tab.id) {
                        "Overlay tab"
                    } else {
                        "Tab"
                    };
                    add(
                        &tab.name,
                        format!(
                            "{kind}  ·  {}  ·  {}",
                            workspace.name,
                            workspace.root.display()
                        ),
                        Target::Navigate(LayoutAction::ActivateTab {
                            workspace: workspace.id,
                            tab: tab.id,
                        }),
                    );
                }
            }
        }
        rows.sort_by_key(|row| row.score);
        rows
    }

    fn palette_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(palette) = &self.palette else { return };
        match event.keystroke.key.as_str() {
            "escape" => {
                self.palette = None;
                self.restore_focus(window, cx);
            }
            "enter" => {
                if let Some(tab) = palette.rename {
                    let name = self.palette_input.read(cx).value().to_string();
                    if !name.trim().is_empty() {
                        self.target(
                            Target::Navigate(LayoutAction::RenameTab { tab, name }),
                            window,
                            cx,
                        );
                    }
                } else {
                    let rows = self.rows();
                    if let Some(row) = rows.get(palette.selected.min(rows.len().saturating_sub(1)))
                    {
                        self.target(row.target.clone(), window, cx);
                    }
                }
            }
            "up" | "down" if palette.rename.is_none() => {
                let count = self.rows().len();
                if let Some(palette) = &mut self.palette {
                    palette.selected = if event.keystroke.key == "up" {
                        palette.selected.saturating_sub(1)
                    } else {
                        (palette.selected + 1).min(count.saturating_sub(1))
                    };
                }
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn palette_element(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let palette = self.palette.as_ref()?;
        let rows = self.rows();
        let start = palette.selected.saturating_sub(7);
        let theme = cx.theme();
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .justify_center()
                .items_start()
                .pt(px(54.))
                .bg(rgba(0x00000055))
                .occlude()
                .capture_key_down(cx.listener(Self::palette_key))
                .child(
                    div()
                        .id("command-palette")
                        .role(Role::Dialog)
                        .aria_label("Command palette")
                        .w(px(560.))
                        .max_w_full()
                        .p_2()
                        .rounded_md()
                        .bg(theme.popover)
                        .text_color(theme.popover_foreground)
                        .border_1()
                        .border_color(theme.border)
                        .shadow_lg()
                        .children(
                            palette
                                .rename
                                .map(|_| div().p_2().text_sm().child("Rename tab")),
                        )
                        .child(Input::new(&self.palette_input))
                        .children((palette.rename.is_none() && rows.is_empty()).then(|| {
                            div()
                                .p_3()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child("No matching commands or tabs")
                        }))
                        .children(rows.into_iter().enumerate().skip(start).take(8).map(
                            |(index, row)| {
                                div()
                                    .id(("palette-result", index))
                                    .role(Role::ListBoxOption)
                                    .aria_label(row.title.clone())
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_3()
                                    .px_3()
                                    .py_2()
                                    .rounded_sm()
                                    .text_sm()
                                    .cursor_pointer()
                                    .when(index == palette.selected, |item| item.bg(theme.accent))
                                    .hover(|style| style.bg(theme.accent))
                                    .child(div().truncate().child(row.title))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child(row.detail),
                                    )
                                    .on_click(cx.listener(move |view, _, window, cx| {
                                        view.target(row.target.clone(), window, cx)
                                    }))
                            },
                        )),
                )
                .into_any_element(),
        )
    }
}

fn fuzzy(query: &str, value: &str) -> Option<usize> {
    let mut chars = value.chars().enumerate();
    let mut penalty = 0;
    for wanted in query.chars().filter(|c| !c.is_whitespace()) {
        penalty += chars.find(|(_, actual)| *actual == wanted)?.0;
    }
    Some(penalty)
}
