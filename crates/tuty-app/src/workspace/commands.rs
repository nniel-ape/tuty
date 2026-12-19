//! Workspace commands are available through the same handlers in menus,
//! shortcuts, toolbar controls and the command palette.
use super::{Command, OpenPalette, TabDrag, WorkspaceView};
use crate::{CloseWindow, Copy, Paste, Quit, SelectScreen, settings, terminal::TerminalView};
use gpui_kit::{assets::IconName, *};
use tuty_protocol::{
    LayoutAction, Placement, Request, SessionId, SurfaceId, Tab, TabId, Workspace, WorkspaceId,
};

// A distinct GPUI action per command lets macOS disable individual menu items
// when their handler is absent from the current focus path.
macro_rules! commands {
    ($($name:ident => $icon:ident, $title:literal $(, $key:literal, $hint:literal)?;)+) => {
        mod native { gpui_kit::actions!(workspace, [$($name),+]); }

        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub(super) enum Builtin { $($name),+ }

        impl Builtin {
            pub(super) const ALL: &[Self] = &[$(Self::$name),+];

            pub(super) fn title(self) -> &'static str {
                match self { $(Self::$name => $title),+ }
            }

            pub(super) fn icon(self) -> IconName {
                match self { $(Self::$name => IconName::$icon),+ }
            }

            pub(super) fn shortcut(self) -> &'static str {
                match self { $(Self::$name => concat!($($hint)?)),+ }
            }

            pub(super) fn action(self) -> Box<dyn Action> {
                match self { $(Self::$name => Box::new(native::$name)),+ }
            }
        }

        pub(crate) fn bind(cx: &mut App) {
            cx.bind_keys([$($(KeyBinding::new($key, native::$name, None),)?)+]);
        }

        impl WorkspaceView {
            pub(super) fn bind_commands(&self, mut root: Div, cx: &Context<Self>) -> Div {
                if self.palette.is_some() || self.switcher.is_some() || self.rename.is_some() || self.menu.is_some() || self.navigation.is_some() {
                    return root;
                }
                $(
                    // Settings belongs to AppView and works in standalone windows too.
                    if Builtin::$name != Builtin::Settings && self.available(Builtin::$name, cx) {
                        root = root.on_action(cx.listener(|view, _: &native::$name, window, cx| {
                            view.perform(Builtin::$name, window, cx);
                        }));
                    }
                )+
                root
            }
        }
    };
}

commands! {
    ToggleSidebar => PanelLeft, "Toggle sidebar", "cmd-ctrl-s", "⌃⌘S";
    Settings => Settings, "Settings", "cmd-,", "⌘,";
    OpenProject => FolderPlus, "Open project folder", "cmd-o", "⌘O";
    OpenEditor => FileCode, "Open editor", "cmd-alt-e", "⌥⌘E";
    OpenGit => GitBranch, "Open Git", "cmd-alt-g", "⌥⌘G";
    FindFile => FileSearch, "Find file", "cmd-p", "⌘P";
    SearchProject => Search, "Search project", "cmd-shift-f", "⇧⌘F";
    RenameWorkspace => Pencil, "Rename workspace";
    CloseProject => X, "Close empty workspace";
    NewTab => SquareTerminal, "New terminal tab", "cmd-t", "⌘T";
    NewOverlay => Layers, "New overlay terminal";
    SplitRight => Columns2, "Split right", "cmd-d", "⌘D";
    BalanceSplit => Columns2, "Balance panes";
    ToggleOverlay => Layers, "Toggle workspace overlay", "cmd-shift-j", "⇧⌘J";
    NextWorkspace => ArrowDown, "Next workspace", "cmd-alt-down", "⌥⌘↓";
    PreviousWorkspace => ArrowUp, "Previous workspace";
    NextTab => ArrowRight, "Next tab", "cmd-alt-right", "⌥⌘→";
    PreviousTab => ArrowLeft, "Previous tab", "cmd-alt-left", "⌥⌘←";
    NextPane => ArrowLeftRight, "Switch split pane", "cmd-alt-up", "⌥⌘↑";
    MoveToTab => SquareTerminal, "Move terminal to new tab";
    MoveToOverlay => Layers, "Move terminal to overlay";
    MoveLeft => ArrowLeft, "Move terminal to left pane";
    MoveRight => ArrowRight, "Move terminal to right pane";
    RenameTab => Pencil, "Rename tab";
    UseTerminalTitle => Terminal, "Use terminal title";
    ClosePane => X, "Close pane";
    CloseTab => X, "Close tab";
    MoveTabToOverlay => Layers, "Move tab to overlay";
    MoveTabToWorkspace => PanelLeft, "Move tab to workspace";
    RestartShell => RefreshCw, "Restart shell";
    Terminate => CircleStop, "Terminate session";
    Reconnect => RefreshCw, "Reconnect";
}

pub(crate) use native::{NewTab, Reconnect, Settings as OpenSettings, Terminate};

pub(crate) fn menus(single_session: bool) -> Vec<Menu> {
    use MenuItem as Item;
    use native::*;
    let mut menus = vec![
        Menu::new("Tuty").items([
            Item::action("Settings…", OpenSettings),
            Item::separator(),
            Item::action("Quit Tuty", Quit),
        ]),
        if single_session {
            Menu::new("File").items([
                Item::action("New Session", NewTab),
                Item::separator(),
                Item::action("Close Window", CloseWindow),
            ])
        } else {
            Menu::new("File").items([
                Item::action("Open Workspace Window", crate::OpenWorkspace),
                Item::action("Open Project…", OpenProject),
                Item::action("Open Editor", OpenEditor),
                Item::action("Open Git", OpenGit),
                Item::action("Find File…", FindFile),
                Item::action("Search Project…", SearchProject),
                Item::separator(),
                Item::action("New Terminal Tab", NewTab),
                Item::action("New Overlay Terminal", NewOverlay),
                Item::separator(),
                Item::action("Rename Workspace…", RenameWorkspace),
                Item::action("Rename Tab…", RenameTab),
                Item::action("Use Terminal Title", UseTerminalTitle),
                Item::separator(),
                Item::action("Close Pane", ClosePane),
                Item::action("Close Tab", CloseTab),
                Item::action("Close Empty Workspace", CloseProject),
                Item::action("Close File or Window", CloseWindow),
                Item::action("Close Workspace Window", crate::CloseWorkspaceWindow),
            ])
        },
        Menu::new("Edit").items([
            Item::action("Undo", gpui_kit::component::input::Undo),
            Item::action("Redo", gpui_kit::component::input::Redo),
            Item::separator(),
            Item::action("Cut", gpui_kit::component::input::Cut),
            Item::action("Copy", Copy),
            Item::action("Paste", Paste),
            Item::action("Select All", SelectScreen),
        ]),
    ];
    if !single_session {
        menus.extend([
            Menu::new("View").items([
                Item::action("Command Palette", OpenPalette),
                Item::action("Toggle Sidebar", ToggleSidebar),
                Item::action("Toggle Workspace Overlay", ToggleOverlay),
                Item::separator(),
                Item::action("Split Right", SplitRight),
                Item::action("Balance Panes", BalanceSplit),
                Item::separator(),
                Item::action("Move Tab to Overlay", MoveTabToOverlay),
                Item::action("Move Tab to Workspace", MoveTabToWorkspace),
                Item::submenu(Menu::new("Move Pane").items([
                    Item::action("New Tab", MoveToTab),
                    Item::action("Overlay", MoveToOverlay),
                    Item::action("Left Pane", MoveLeft),
                    Item::action("Right Pane", MoveRight),
                ])),
            ]),
            Menu::new("Navigate").items([
                Item::action("Previous Workspace", PreviousWorkspace),
                Item::action("Next Workspace", NextWorkspace),
                Item::separator(),
                Item::action("Previous Tab", PreviousTab),
                Item::action("Next Tab", NextTab),
                Item::action("Switch Split Pane", NextPane),
            ]),
        ]);
    }
    let mut terminal = vec![Item::action("Reconnect", Reconnect)];
    if !single_session {
        terminal.push(Item::action("Restart Shell", RestartShell));
    }
    terminal.push(Item::separator());
    terminal.push(Item::action("Terminate Session…", Terminate));
    menus.push(Menu::new("Terminal").items(terminal));
    menus
}

/// Capture the actual IDs when a menu or palette opens. A mouse target can
/// differ from keyboard focus, even within the same tab.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Origin {
    pub workspace: Option<WorkspaceId>,
    pub tab: Option<TabId>,
    pub overlay: bool,
    pub surface: Option<SurfaceId>,
    pub session: Option<SessionId>,
}

impl Origin {
    pub fn workspace(workspace: WorkspaceId) -> Self {
        Self {
            workspace: Some(workspace),
            ..Self::default()
        }
    }

    pub fn source(self) -> Option<TabDrag> {
        Some(TabDrag {
            workspace: self.workspace?,
            tab: self.tab?,
            overlay: self.overlay,
        })
    }
}

impl WorkspaceView {
    pub(super) fn tab_origin(&self, source: TabDrag, surface: SurfaceId) -> Origin {
        Origin {
            workspace: Some(source.workspace),
            tab: Some(source.tab),
            overlay: source.overlay,
            surface: Some(surface),
            session: self
                .layout
                .as_ref()
                .and_then(|l| l.surface(surface)?.session),
        }
    }

    pub(super) fn origin(&self) -> Origin {
        let Some(item) = self.active() else {
            return Origin::default();
        };
        let Some(tab) = item.visible_tab() else {
            return Origin::workspace(item.id);
        };
        self.tab_origin(
            TabDrag {
                workspace: item.id,
                tab: tab.id,
                overlay: item.overlay_visible,
            },
            tab.focus,
        )
    }

    pub(super) fn workspace_at(&self, target: Origin) -> Option<&Workspace> {
        self.layout.as_ref()?.tree.workspace(target.workspace?)
    }

    pub(super) fn tab_at(&self, target: Origin) -> Option<&Tab> {
        let item = self.workspace_at(target)?;
        let tabs = if target.overlay {
            &item.overlay
        } else {
            &item.tabs
        };
        tabs.iter().find(|t| Some(t.id) == target.tab)
    }

    pub(super) fn is_live(&self, target: Origin) -> bool {
        if target.workspace.is_some() && self.workspace_at(target).is_none() {
            return false;
        }
        if target.tab.is_none() {
            return true;
        }
        self.tab_at(target).is_some_and(|tab| {
            target.surface.is_some_and(|id| {
                tab.surfaces().any(|s| s == id)
                    && self
                        .layout
                        .as_ref()
                        .and_then(|l| l.surface(id))
                        .is_some_and(|s| s.session == target.session)
            })
        })
    }

    pub(super) fn available(&self, command: Builtin, cx: &App) -> bool {
        self.available_at(command, self.origin(), cx)
    }

    pub(super) fn available_at(&self, command: Builtin, target: Origin, cx: &App) -> bool {
        use Builtin::*;
        if matches!(command, Reconnect | Settings) {
            return true;
        }
        if command == ToggleSidebar {
            return !target.overlay;
        }
        if !self.connected || self.navigation.as_ref().is_some_and(|n| n.show_progress) {
            return false;
        }
        if command == OpenProject {
            return true;
        }
        let Some(workspace) = self.workspace_at(target) else {
            return false;
        };
        let tab = self.tab_at(target);
        match command {
            CloseProject => workspace.tabs.is_empty() && workspace.overlay.is_empty(),
            SplitRight => !target.overlay && tab.is_some_and(|tab| tab.right.is_none()),
            PreviousWorkspace | NextWorkspace => self
                .layout
                .as_ref()
                .is_some_and(|layout| layout.tree.workspaces.len() > 1),
            PreviousTab | NextTab => {
                if target.overlay {
                    workspace.overlay.len() > 1
                } else {
                    workspace.tabs.len() > 1
                }
            }
            NextPane | BalanceSplit | ClosePane => tab.is_some_and(|tab| tab.right.is_some()),
            MoveToOverlay | MoveTabToOverlay => !target.overlay && tab.is_some(),
            MoveTabToWorkspace => target.overlay && tab.is_some(),
            MoveToTab => tab.is_some_and(|tab| target.overlay || tab.right.is_some()),
            MoveLeft | MoveRight => {
                let Some(main) = workspace
                    .tabs
                    .iter()
                    .find(|t| Some(t.id) == workspace.active_tab)
                else {
                    return false;
                };
                if target.overlay {
                    tab.is_some() && main.right.is_none()
                } else {
                    tab.is_some_and(|t| {
                        t.right.is_some()
                            && target.surface
                                != if command == MoveLeft {
                                    Some(t.left)
                                } else {
                                    t.right
                                }
                    })
                }
            }
            UseTerminalTitle => tab.is_some_and(|tab| {
                !tab.automatic_title && self.extension_icon(tab.focus).is_none()
            }),
            RenameTab | CloseTab => tab.is_some(),
            RestartShell | Terminate => target
                .surface
                .and_then(|id| self.panes.get(&id))
                .is_some_and(|pane| {
                    Some(pane.session) == target.session
                        && if command == RestartShell {
                            pane.view.read(cx).exited()
                        } else {
                            pane.view.read(cx).running()
                        }
                }),
            _ => true,
        }
    }

    pub(super) fn perform(
        &mut self,
        command: Builtin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.perform_at(command, self.origin(), window, cx);
    }

    pub(super) fn perform_at(
        &mut self,
        command: Builtin,
        target: Origin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use Builtin::*;
        // PopupMenu dismisses after invoking an item. Release its highlight
        // before an action can replace the trigger with an inline editor.
        if self.menu.take().is_some() {
            cx.notify();
        }
        if self.navigation.is_some() && !matches!(command, ToggleSidebar | Settings | Reconnect) {
            return;
        }
        if !self.is_live(target) || !self.available_at(command, target, cx) {
            self.message = "This action is no longer available.".into();
            self.restore_focus(window, cx);
            cx.notify();
            return;
        }
        match command {
            ToggleSidebar => {
                self.sidebar_hidden = !self.sidebar_hidden;
                if !self.sidebar_hidden {
                    self.reveal_active();
                }
                self.restore_focus(window, cx);
                cx.notify();
                return;
            }
            OpenProject => return self.pick_directory(window, cx),
            Settings => {
                self.restore_focus(window, cx);
                window.dispatch_action(Box::new(OpenSettings), cx);
                return;
            }
            Reconnect => {
                self.send(Command::Reconnect, cx);
                for pane in self.panes.values().filter(|pane| pane.visible) {
                    pane.view.update(cx, TerminalView::reconnect);
                }
                return;
            }
            _ => {}
        }
        let Some(workspace) = self.workspace_at(target) else {
            return;
        };
        let id = workspace.id;
        let tab = self.tab_at(target);
        let action = match command {
            OpenGit => return self.open_extension::<tuty_git::Git>(id, None, window, cx),
            OpenEditor | FindFile | SearchProject => {
                let intent = match command {
                    FindFile => Some(tuty_extension::Intent::Command("files")),
                    SearchProject => Some(tuty_extension::Intent::Command("search")),
                    _ => None,
                };
                return self.open_extension::<tuty_editor::Editor>(id, intent, window, cx);
            }
            NewTab => return self.launch_in(id, Placement::Tab, window, cx),
            NewOverlay => return self.launch_in(id, Placement::Overlay, window, cx),
            SplitRight => {
                if let Some(tab) = tab {
                    self.launch_in(id, Placement::Right { tab: tab.id }, window, cx);
                }
                return;
            }
            ToggleOverlay if workspace.overlay.is_empty() => {
                return self.launch_in(id, Placement::Overlay, window, cx);
            }
            ToggleOverlay => LayoutAction::Overlay {
                workspace: id,
                visible: None,
            },
            CloseProject => LayoutAction::CloseWorkspace { workspace: id },
            NextWorkspace | PreviousWorkspace => {
                let Some(layout) = &self.layout else { return };
                let Some(workspace) = adjacent(
                    &layout.tree.workspaces,
                    |w| w.id == id,
                    command == PreviousWorkspace,
                ) else {
                    return;
                };
                LayoutAction::ActivateWorkspace {
                    workspace: workspace.id,
                }
            }
            NextTab | PreviousTab => {
                let items = if target.overlay {
                    &workspace.overlay
                } else {
                    &workspace.tabs
                };
                let Some(next) =
                    adjacent(items, |t| Some(t.id) == target.tab, command == PreviousTab)
                else {
                    return;
                };
                LayoutAction::ActivateTab {
                    workspace: id,
                    tab: next.id,
                }
            }
            NextPane => {
                let Some(tab) = tab else { return };
                let Some(right) = tab.right else { return };
                LayoutAction::Focus {
                    surface: if tab.focus == tab.left {
                        right
                    } else {
                        tab.left
                    },
                }
            }
            BalanceSplit => {
                if let Some(tab) = tab {
                    self.resize_split(tab.id, 500, cx);
                }
                return;
            }
            RestartShell => {
                if let Some(surface) = target.surface {
                    self.request(Request::Restore { surface }, cx);
                }
                return;
            }
            Terminate => {
                if let Some(id) = target.session {
                    settings::confirm_terminate(window, cx, move |view, cx| {
                        view.request(Request::Terminate { id }, cx)
                    });
                }
                return;
            }
            RenameWorkspace => return self.start_rename(Origin::workspace(id), window, cx),
            RenameTab => return self.start_rename(target, window, cx),
            UseTerminalTitle => {
                if let Some(tab) = tab {
                    self.action(LayoutAction::UseTerminalTitle { tab: tab.id }, cx);
                }
                return;
            }
            ClosePane | CloseTab => {
                let Some(tab) = tab else { return };
                let pane = if command == ClosePane {
                    let Some(surface) = target.surface else {
                        return;
                    };
                    Some(surface)
                } else {
                    None
                };
                if let Some(target) = self
                    .layout
                    .as_ref()
                    .and_then(|l| l.close_target(id, tab.id, pane))
                {
                    self.close_with_extensions(Some(target), window, cx);
                }
                return;
            }
            MoveTabToOverlay | MoveTabToWorkspace => {
                if let Some(source) = target.source() {
                    self.move_tab(source, command == MoveTabToOverlay, None, false, window, cx);
                }
                return;
            }
            MoveToTab | MoveToOverlay | MoveLeft | MoveRight => {
                let Some(surface) = target.surface else {
                    return;
                };
                let placement = match command {
                    MoveToTab => Placement::Tab,
                    MoveToOverlay => Placement::Overlay,
                    _ => {
                        let Some(tab) = (if target.overlay {
                            workspace.active_tab
                        } else {
                            target.tab
                        }) else {
                            return;
                        };
                        if command == MoveLeft {
                            Placement::Left { tab }
                        } else {
                            Placement::Right { tab }
                        }
                    }
                };
                LayoutAction::Move { surface, placement }
            }
            _ => return,
        };
        self.navigate(Request::Layout(action), window, cx);
    }
}

fn adjacent<T>(items: &[T], current: impl Fn(&T) -> bool, backwards: bool) -> Option<&T> {
    let i = items.iter().position(current)?;
    let delta = if backwards { items.len() - 1 } else { 1 };
    items.get((i + delta) % items.len())
}
