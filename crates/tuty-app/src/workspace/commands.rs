//! Workspace commands are available through the same handlers in menus,
//! shortcuts, toolbar controls and the command palette.
use super::{Command, OpenPalette, TabDrag, WorkspaceView, close::PendingClose};
use crate::{CloseWindow, Copy, Paste, Quit, SelectScreen, settings, terminal::TerminalView};
use gpui_kit::{assets::IconName, *};
use std::time::SystemTime;
use tuty_protocol::{
    LayoutAction, Placement, RecentId, Request, SessionId, SplitAxis, SurfaceId, Tab, TabId,
    UndoId, UndoableClose, Workspace, WorkspaceId,
};

// A distinct GPUI action per command lets macOS disable individual menu items
// when their handler is absent from the current focus path.
macro_rules! commands {
    ($($name:ident => $icon:ident, $title:literal $(, $key:literal, $hint:literal)?;)+) => {
        mod native { gpui_kit::actions!(workspace, [$($name),+]); }

        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub(crate) enum Builtin { $($name),+ }

        impl Builtin {
            pub(crate) const ALL: &[Self] = &[$(Self::$name),+];

            pub(crate) fn title(self) -> &'static str {
                match self { $(Self::$name => $title),+ }
            }

            pub(super) fn icon(self) -> IconName {
                match self { $(Self::$name => IconName::$icon),+ }
            }

            pub(crate) fn preference_key(self) -> &'static str {
                match self { $(Self::$name => stringify!($name)),+ }
            }

            pub(crate) fn history_key(self) -> String {
                format!("builtin:{}", self.preference_key())
            }

            pub(crate) fn record(self, cx: &mut App) {
                crate::command_history::record(cx, self.history_key());
            }

            pub(crate) fn default_key(self) -> &'static str {
                match self { $(Self::$name => concat!($($key)?)),+ }
            }

            fn default_context(self) -> &'static str {
                match self { $(Self::$name => concat!("Default", stringify!($name))),+ }
            }

            pub(crate) fn shortcut(self, cx: &App) -> String {
                self.override_binding(cx)
                    .as_ref()
                    .and_then(super::custom::shortcut_label)
                    .unwrap_or_else(|| match self { $(Self::$name => concat!($($hint)?).into()),+ })
            }

            pub(super) fn with_shortcut(self, label: &str, cx: &App) -> String {
                let shortcut = self.shortcut(cx);
                if shortcut.is_empty() {
                    label.to_owned()
                } else {
                    format!("{label}  {shortcut}")
                }
            }

            pub(super) fn override_binding(self, cx: &App) -> Option<KeyBinding> {
                if self == Self::Settings || !settings::installed(cx) {
                    return None;
                }
                let keys = settings::current(cx).keybindings.commands.get(self.preference_key())?;
                KeyBinding::load(keys, self.action(), None, false, None, cx).ok()
                    .filter(|binding| binding.keystrokes().len() == 1)
            }

            pub(super) fn action(self) -> Box<dyn Action> {
                match self { $(Self::$name => Box::new(native::$name)),+ }
            }
        }

        pub(crate) fn bind(cx: &mut App) {
            cx.set_global(tuty_editor::SearchLabels {
                find_file: |cx| Builtin::FindFile.with_shortcut(Builtin::FindFile.title(), cx),
                search_project: |cx| Builtin::SearchProject.with_shortcut(Builtin::SearchProject.title(), cx),
            });
            cx.bind_keys([
                KeyBinding::new("cmd-shift-=", native::LargerFont, Some("DefaultLargerFont")),
                KeyBinding::new("cmd-+", native::LargerFont, Some("DefaultLargerFont")),
            ]);
            $($(
                let command = Builtin::$name;
                let context = match command {
                    Builtin::Settings => None,
                    Builtin::NewTab => Some("DefaultNewTab || StandaloneTerminal"),
                    // Project search shares this chord with the editor input's Replace action.
                    // Group the descendant check because || binds more tightly than >.
                    Builtin::SearchProject => Some("DefaultSearchProject || (DefaultSearchProject > Input)"),
                    _ => Some(command.default_context()),
                };
                cx.bind_keys([KeyBinding::new($key, native::$name, context)]);
            )?)+
        }

        impl WorkspaceView {
            pub(super) fn bind_commands(&self, mut root: Div, cx: &Context<Self>) -> Div {
                if self.picker.is_some() || self.palette.is_some() || self.switcher.is_some() || self.rename.is_some() || self.menu.is_some() || self.navigation.is_some() {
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
                let mut defaults = KeyContext::default();
                for command in Builtin::ALL {
                    if command.override_binding(cx).is_none() {
                        defaults.add(command.default_context());
                    }
                }
                root.key_context(defaults)
            }
        }
    };
}

commands! {
    ToggleSidebar => PanelLeft, "Toggle sidebar", "cmd-ctrl-s", "⌃⌘S";
    ExpandWorkspaces => ChevronDown, "Expand Workspaces";
    CollapseWorkspaces => ChevronUp, "Collapse Workspaces";
    EditExtensionBar => Settings, "Customize Extension Bar…";
    Settings => Settings, "Settings", "cmd-,", "⌘,";
    OpenProject => FolderPlus, "Open Workspace", "cmd-o", "⌘O";
    OpenEditor => FileCode, "Open editor", "cmd-alt-e", "⌥⌘E";
    OpenGit => GitBranch, "Open Git", "cmd-alt-g", "⌥⌘G";
    FindFile => FileSearch, "Find file", "cmd-p", "⌘P";
    SearchProject => Search, "Search project", "cmd-shift-f", "⇧⌘F";
    RenameWorkspace => Pencil, "Rename workspace";
    CloseProject => X, "Close Workspace";
    Dashboard => LayoutGrid, "Dashboard", "cmd-alt-0", "⌥⌘0";
    QuickTerminal => SquareTerminal, "Quick Terminal";
    TerminateScratch => CircleStop, "Terminate Scratch Terminal";
    ToggleScratch => SquareTerminal, "Scratch Terminal", "cmd-j", "⌘J";
    NewLayout => PanelsLeftBottom, "New Layout";
    NewTab => SquareTerminal, "New terminal tab", "cmd-t", "⌘T";
    DuplicateSession => Copy, "Duplicate Session";
    SplitRight => Columns2, "Split right or toggle split", "cmd-d", "⌘D";
    FindTerminal => Search, "Find in terminal", "cmd-f", "⌘F";
    FindNext => ArrowDown, "Find next in terminal", "cmd-g", "⌘G";
    FindPrevious => ArrowUp, "Find previous in terminal", "cmd-shift-g", "⇧⌘G";
    LargerFont => Maximize, "Increase terminal font", "cmd-=", "⌘+";
    SmallerFont => ArrowDown, "Decrease terminal font", "cmd--", "⌘−";
    ResetFont => SquareTerminal, "Reset terminal font", "cmd-0", "⌘0";
    ClearOutput => X, "Clear terminal output", "cmd-k", "⌘K";
    BalanceSplit => Columns2, "Balance panes";
    SendMessage => Send, "Send Message";
    OpenInbox => Inbox, "Open Inbox";
    SplitDown => Rows2, "Split Down";
    StackPanes => Rows2, "Stack Panes";
    SideBySide => Columns2, "Arrange Panes Side by Side";
    FocusTop => ArrowUp, "Focus top pane", "cmd-alt-up", "⌥⌘↑";
    FocusBottom => ArrowDown, "Focus bottom pane", "cmd-alt-down", "⌥⌘↓";
    MoveTop => ArrowUp, "Move terminal to top pane";
    MoveBottom => ArrowDown, "Move terminal to bottom pane";
    NextWorkspace => ArrowDown, "Next workspace", "cmd-ctrl-down", "⌃⌘↓";
    PreviousWorkspace => ArrowUp, "Previous workspace", "cmd-ctrl-up", "⌃⌘↑";
    GoBack => ArrowLeft,"Go back","cmd-[","⌘[";
    GoForward => ArrowRight,"Go forward","cmd-]","⌘]";
    NextWaitingAgent => BellDot, "Go to Next Waiting Agent";
    NextTab => ArrowRight, "Next tab", "cmd-shift-]", "⇧⌘]";
    PreviousTab => ArrowLeft, "Previous tab", "cmd-shift-[", "⇧⌘[";
    FocusLeft => ArrowLeft, "Focus left pane", "cmd-alt-left", "⌥⌘←";
    FocusRight => ArrowRight, "Focus right pane", "cmd-alt-right", "⌥⌘→";
    ZoomPane => Maximize, "Toggle pane zoom", "cmd-shift-enter", "⇧⌘↩";
    Tab1 => SquareTerminal, "Go to tab 1", "cmd-1", "⌘1";
    Tab2 => SquareTerminal, "Go to tab 2", "cmd-2", "⌘2";
    Tab3 => SquareTerminal, "Go to tab 3", "cmd-3", "⌘3";
    Tab4 => SquareTerminal, "Go to tab 4", "cmd-4", "⌘4";
    Tab5 => SquareTerminal, "Go to tab 5", "cmd-5", "⌘5";
    Tab6 => SquareTerminal, "Go to tab 6", "cmd-6", "⌘6";
    Tab7 => SquareTerminal, "Go to tab 7", "cmd-7", "⌘7";
    Tab8 => SquareTerminal, "Go to tab 8", "cmd-8", "⌘8";
    Tab9 => SquareTerminal, "Go to tab 9", "cmd-9", "⌘9";
    NextPane => ArrowLeftRight, "Switch split pane";
    ReturnFromTool => ArrowLeft, "Return to workspace";
    MoveToolToFullscreen => Maximize, "Show tool fullscreen";
    MoveToolToTab => AppWindow, "Move tool to tab";
    MoveToolToSplit => PanelRightOpen, "Move tool to split";
    CloseTool => X, "Close fullscreen tool";
    MoveToTab => SquareTerminal, "Move terminal to new tab";
    MoveLeft => ArrowLeft, "Move terminal to left pane";
    MoveRight => ArrowRight, "Move terminal to right pane";
    RenameTab => Pencil, "Rename tab";
    UseTerminalTitle => Terminal, "Use terminal title";
    ClosePane => X, "Close pane";
    CloseTab => X, "Close tab", "cmd-alt-w", "⌥⌘W";
    ReopenClosedTab => ArrowLeft, "Reopen Closed Tab", "cmd-shift-t", "⇧⌘T";
    ReopenRecent => ArrowLeft, "Reopen Recent Item";
    RestartShell => RefreshCw, "Restart shell";
    Terminate => CircleStop, "Terminate session";
    Reconnect => RefreshCw, "Reconnect";
}

impl Builtin {
    fn tab_index(self) -> Option<usize> {
        use Builtin::*;
        [Tab1, Tab2, Tab3, Tab4, Tab5, Tab6, Tab7, Tab8, Tab9]
            .iter()
            .position(|&item| item == self)
    }
}

pub(crate) use native::{NewTab, Reconnect, Settings as OpenSettings, Terminate};

pub(crate) fn terminal_keys(mut root: Div, cx: &Context<TerminalView>) -> Div {
    let mut defaults = KeyContext::default();
    macro_rules! key {
        ($name:ident) => {{
            let command = Builtin::$name;
            defaults.add(command.default_context());
            root = root.on_action(cx.listener(move |view, _: &native::$name, window, cx| {
                view.terminal_action(command, window, cx)
            }));
        }};
    }
    key!(FindTerminal);
    key!(FindNext);
    key!(FindPrevious);
    key!(LargerFont);
    key!(SmallerFont);
    key!(ResetFont);
    key!(ClearOutput);
    root.key_context(defaults)
}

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
                Item::action("Open Workspace…", OpenProject),
                Item::action("Open Editor", OpenEditor),
                Item::action("Open Git", OpenGit),
                Item::action("Quick Terminal", QuickTerminal),
                Item::action("Dashboard", Dashboard),
                Item::action("Find File…", FindFile),
                Item::action("Search Project…", SearchProject),
                Item::separator(),
                Item::action("New Terminal Tab", NewTab),
                Item::action("New Layout", NewLayout),
                Item::separator(),
                Item::action("Rename Workspace…", RenameWorkspace),
                Item::action("Rename Tab…", RenameTab),
                Item::action("Use Terminal Title", UseTerminalTitle),
                Item::separator(),
                Item::action("Close Pane", ClosePane),
                Item::action("Close Tab", CloseTab),
                Item::action("Reopen Closed Tab (New Shell After 10s)", ReopenClosedTab),
                Item::action("Reopen Recent Item", ReopenRecent),
                Item::action("Close Workspace", CloseProject),
                Item::action("Close Active Item", CloseWindow),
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
                Item::action("Expand Workspaces", ExpandWorkspaces),
                Item::action("Collapse Workspaces", CollapseWorkspaces),
                Item::separator(),
                Item::action("Split Right or Toggle Split", SplitRight),
                Item::action("Split Down", SplitDown),
                Item::action("Balance Panes", BalanceSplit),
                Item::action("Stack Panes", StackPanes),
                Item::action("Arrange Panes Side by Side", SideBySide),
                Item::separator(),
                Item::submenu(Menu::new("Move Pane").items([
                    Item::action("New Tab", MoveToTab),
                    Item::action("Left Pane", MoveLeft),
                    Item::action("Right Pane", MoveRight),
                    Item::action("Top Pane", MoveTop),
                    Item::action("Bottom Pane", MoveBottom),
                ])),
            ]),
            Menu::new("Navigate").items([
                Item::action("Back", GoBack),
                Item::action("Forward", GoForward),
                Item::action("Previous Workspace", PreviousWorkspace),
                Item::action("Next Workspace", NextWorkspace),
                Item::action("Go to Next Waiting Agent", NextWaitingAgent),
                Item::separator(),
                Item::action("Previous Tab", PreviousTab),
                Item::action("Next Tab", NextTab),
                Item::action("Switch Split Pane", NextPane),
                Item::action("Focus Left Pane", FocusLeft),
                Item::action("Focus Right Pane", FocusRight),
                Item::action("Focus Top Pane", FocusTop),
                Item::action("Focus Bottom Pane", FocusBottom),
                Item::action("Toggle Pane Zoom", ZoomPane),
            ]),
        ]);
    }
    let mut terminal = vec![Item::action("Reconnect", Reconnect)];
    if !single_session {
        terminal.push(Item::action("Restart Shell", RestartShell));
    }
    terminal.extend([
        Item::action("Find in Terminal", FindTerminal),
        Item::action("Find Next", FindNext),
        Item::action("Find Previous", FindPrevious),
        Item::action("Increase Font", LargerFont),
        Item::action("Decrease Font", SmallerFont),
        Item::action("Reset Font", ResetFont),
        Item::action("Clear Output", ClearOutput),
    ]);
    terminal.push(Item::separator());
    terminal.push(Item::action("Terminate Session…", Terminate));
    menus.push(Menu::new("Terminal").items(terminal));
    menus
}

/// Capture the actual IDs when a menu or palette opens. A mouse target can
/// differ from keyboard focus, even within the same tab.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Origin {
    pub scene: Option<super::scenes::Id>,
    pub workspace: Option<WorkspaceId>,
    pub tab: Option<TabId>,
    pub surface: Option<SurfaceId>,
    pub session: Option<SessionId>,
}

impl Origin {
    pub fn scene(id: super::scenes::Id) -> Self {
        Self {
            scene: Some(id),
            ..Self::default()
        }
    }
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
        })
    }
}

impl WorkspaceView {
    pub(super) fn tab_origin(&self, source: TabDrag, surface: SurfaceId) -> Origin {
        Origin {
            scene: None,
            workspace: Some(source.workspace),
            tab: Some(source.tab),
            surface: Some(surface),
            session: self
                .layout
                .as_ref()
                .and_then(|l| l.surface(surface)?.session),
        }
    }

    pub(super) fn origin(&self) -> Origin {
        if let Some(scene) = self.scenes.current() {
            let source = scene
                .focus
                .filter(|s| self.layout.as_ref().is_some_and(|l| s.resolve(l).is_some()));
            return Origin {
                scene: Some(scene.id),
                workspace: self.active().map(|w| w.id),
                surface: source.map(|s| s.surface),
                session: source.map(|s| s.session),
                tab: None,
            };
        }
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
            },
            tab.focus,
        )
    }

    pub(super) fn workspace_at(&self, target: Origin) -> Option<&Workspace> {
        self.layout.as_ref()?.tree.workspace(target.workspace?)
    }

    pub(super) fn tab_at(&self, target: Origin) -> Option<&Tab> {
        let item = self.workspace_at(target)?;
        item.tabs.iter().find(|t| Some(t.id) == target.tab)
    }

    fn duplicate_target(&self, target: Origin) -> Option<SessionId> {
        let layout = self.layout.as_ref()?;
        self.tab_at(target)?
            .surfaces()
            .find_map(|id| layout.surface(id)?.session)
    }

    pub(super) fn is_live(&self, target: Origin) -> bool {
        if let Some(id) = target.scene {
            return self.scenes.get(id).is_some()
                && (target == Origin::scene(id) || target == self.origin());
        }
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

    pub(super) fn reopen_target(&self) -> Option<ReopenTab> {
        let layout = self.layout.as_ref()?;
        reopen_target(
            layout.undoable_close.as_ref(),
            layout.recent_tab,
            SystemTime::now(),
        )
    }

    pub(super) fn available(&self, command: Builtin, cx: &App) -> bool {
        self.available_at(command, self.origin(), cx)
    }

    pub(super) fn available_at(&self, command: Builtin, target: Origin, cx: &App) -> bool {
        use Builtin::*;
        if target.scene.is_some()
            && !matches!(
                command,
                Reconnect
                    | Settings
                    | QuickTerminal
                    | ToggleSidebar
                    | ExpandWorkspaces
                    | CollapseWorkspaces
                    | NewLayout
                    | NewTab
                    | OpenProject
                    | OpenEditor
                    | OpenGit
                    | FindFile
                    | SearchProject
                    | FindTerminal
                    | FindNext
                    | FindPrevious
                    | LargerFont
                    | SmallerFont
                    | ResetFont
                    | ClearOutput
                    | Dashboard
                    | SendMessage
                    | OpenInbox
            )
        {
            return false;
        }
        if matches!(command, Reconnect | Settings | QuickTerminal) {
            return true;
        }
        if command == ToggleSidebar {
            return true;
        }
        if !self.connected || self.navigation.as_ref().is_some_and(|n| n.show_progress) {
            return false;
        }
        if matches!(
            command,
            FindTerminal
                | FindNext
                | FindPrevious
                | LargerFont
                | SmallerFont
                | ResetFont
                | ClearOutput
        ) {
            return self
                .presented_focus()
                .is_some_and(|id| self.panes.contains_key(&id));
        }
        if matches!(command, GoBack | GoForward) {
            return self
                .layout
                .as_ref()
                .and_then(|l| {
                    self.switch_history
                        .destination(&l.tree, command == GoForward)
                })
                .is_some();
        }
        if command == EditExtensionBar {
            return true;
        }
        if matches!(command, SendMessage | OpenInbox) {
            return self.mail_session().is_some();
        }
        if command == ReopenClosedTab {
            if self
                .presented_focus()
                .and_then(|id| self.extensions.get(&id))
                .is_some()
            {
                return false;
            }
            return self.reopen_target().is_some();
        }
        if command == ReopenRecent {
            return self
                .layout
                .as_ref()
                .is_some_and(|layout| layout.recent_close.is_some());
        }
        if matches!(command, Dashboard | NewLayout) {
            return self.layout.is_some();
        }
        if self.dashboard.is_some() {
            return false;
        }
        if command == OpenProject {
            return !self.picking_directory;
        }
        if command == ToggleScratch {
            return self.scratch_available(cx);
        }
        if command == TerminateScratch {
            return self.scratch_is_running(cx);
        }
        let Some(workspace) = self.workspace_at(target) else {
            return false;
        };
        let fullscreen = self
            .active()
            .is_some_and(|active| active.id == workspace.id)
            && self.fullscreen_surface().is_some();
        if (fullscreen || self.scratch.surface().is_some())
            && matches!(
                command,
                SplitRight
                    | SplitDown
                    | StackPanes
                    | SideBySide
                    | FocusLeft
                    | FocusRight
                    | FocusTop
                    | FocusBottom
                    | ZoomPane
                    | MoveTop
                    | MoveBottom
                    | DuplicateSession
                    | NextPane
                    | BalanceSplit
                    | RenameTab
                    | UseTerminalTitle
                    | CloseTab
                    | ClosePane
                    | MoveToTab
                    | MoveLeft
                    | MoveRight
                    | RestartShell
                    | Terminate
            )
        {
            return false;
        }
        let tab = self.tab_at(target);
        match command {
            OpenEditor | FindFile | SearchProject => self.extension_can_open(
                workspace,
                settings::extension_bar::ExtensionItem::Editor,
                cx,
            ),
            OpenGit => {
                self.extension_can_open(workspace, settings::extension_bar::ExtensionItem::Git, cx)
            }
            ReturnFromTool | MoveToolToTab | CloseTool => fullscreen,
            MoveToolToSplit => fullscreen && tab.is_some_and(|tab| tab.right.is_none()),
            MoveToolToFullscreen => {
                self.fullscreen_surface().is_none()
                    && tab.is_some()
                    && target
                        .surface
                        .is_some_and(|id| self.extension_icon(id).is_some())
            }
            CloseProject => !self.confirming,
            SplitRight => tab.is_some(),
            SplitDown => tab.is_some_and(|t| t.right.is_none()),
            StackPanes | FocusLeft | FocusRight => {
                tab.is_some_and(|t| t.right.is_some() && t.split_axis == SplitAxis::Vertical)
            }
            SideBySide | FocusTop | FocusBottom => {
                tab.is_some_and(|t| t.right.is_some() && t.split_axis == SplitAxis::Horizontal)
            }
            item if item.tab_index().is_some() => {
                item.tab_index().is_some_and(|i| i < workspace.tabs.len())
            }
            DuplicateSession => self.duplicate_target(target).is_some(),
            PreviousWorkspace | NextWorkspace => self
                .layout
                .as_ref()
                .is_some_and(|layout| layout.tree.workspaces.len() > 1),
            NextWaitingAgent => self.next_waiting_agent().is_some(),
            PreviousTab | NextTab => workspace.tabs.len() > 1,
            ZoomPane | NextPane | BalanceSplit | ClosePane | MoveToTab => {
                tab.is_some_and(|tab| tab.right.is_some())
            }
            MoveLeft | MoveRight | MoveTop | MoveBottom => tab.is_some_and(|tab| {
                (matches!(command, MoveLeft | MoveRight) == (tab.split_axis == SplitAxis::Vertical))
                    && tab.right.is_some()
                    && target.surface
                        != if matches!(command, MoveLeft | MoveTop) {
                            Some(tab.left)
                        } else {
                            tab.right
                        }
            }),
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
        if command == OpenProject && self.picking_directory {
            return;
        }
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
        if !matches!(command, SendMessage | OpenInbox | Settings | QuickTerminal) {
            command.record(cx);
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
            ExpandWorkspaces | CollapseWorkspaces => {
                self.pending_fold = None;
                self.action(
                    LayoutAction::SetSidebarCollapsed {
                        collapsed: command == CollapseWorkspaces,
                    },
                    cx,
                );
                self.restore_focus(window, cx);
                return;
            }
            ReopenClosedTab => {
                let request = match self.reopen_target() {
                    Some(ReopenTab::Live(id)) => Request::UndoClose { id },
                    Some(ReopenTab::NewShell(id)) => Request::OpenRecent {
                        target: Some(id.to_string()),
                    },
                    None => return,
                };
                self.navigate(request, window, cx);
                return;
            }
            ReopenRecent => {
                if let Some(id) = self.layout.as_ref().and_then(|layout| layout.recent_close) {
                    self.navigate(
                        Request::OpenRecent {
                            target: Some(id.to_string()),
                        },
                        window,
                        cx,
                    );
                }
                return;
            }
            SendMessage | OpenInbox => {
                if let Some(owner) = self.mail_session() {
                    self.open_mail(command, owner, window, cx);
                }
                return;
            }
            FindTerminal | FindNext | FindPrevious | LargerFont | SmallerFont | ResetFont
            | ClearOutput => {
                if let Some(pane) = self.presented_focus().and_then(|id| self.panes.get(&id)) {
                    pane.view
                        .update(cx, |v, cx| v.terminal_action(command, window, cx));
                    if matches!(command, FindTerminal | FindNext | FindPrevious) {
                        return;
                    }
                }
                self.restore_focus(window, cx);
                return;
            }
            GoBack | GoForward => {
                if let Some((index, surface)) = self.layout.as_ref().and_then(|l| {
                    self.switch_history
                        .destination(&l.tree, command == GoForward)
                }) {
                    self.switch_history.expect_visit(index);
                    self.navigate(Request::Layout(LayoutAction::Focus { surface }), window, cx);
                }
                return;
            }
            NewLayout => return self.create_scene(window, cx),
            QuickTerminal => return crate::quick::toggle(cx),
            Dashboard => return self.toggle_dashboard(window, cx),
            ToggleScratch => return self.toggle_scratch(window, cx),
            TerminateScratch => return self.terminate_scratch(window, cx),
            OpenProject => return self.pick_directory(window, cx),
            EditExtensionBar => return self.start_bar_edit(window, cx),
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
            item if item.tab_index().is_some() => {
                let Some(tab) = item.tab_index().and_then(|i| workspace.tabs.get(i)) else {
                    return;
                };
                LayoutAction::ActivateTab {
                    workspace: id,
                    tab: tab.id,
                }
            }
            ZoomPane => {
                self.zoomed = if self.zoomed.is_some() {
                    None
                } else {
                    target.surface
                };
                self.restore_focus(window, cx);
                cx.notify();
                return;
            }
            FocusLeft | FocusRight | FocusTop | FocusBottom => {
                let Some(tab) = tab else { return };
                LayoutAction::Focus {
                    surface: if matches!(command, FocusLeft | FocusTop) {
                        tab.left
                    } else {
                        tab.right.unwrap_or(tab.left)
                    },
                }
            }
            ReturnFromTool => return self.hide_fullscreen(window, cx),
            CloseTool => return self.close_fullscreen(window, cx),
            MoveToolToFullscreen | MoveToolToTab | MoveToolToSplit => {
                let (surface, placement) = match command {
                    MoveToolToFullscreen => (target.surface, Placement::Fullscreen),
                    MoveToolToSplit => (
                        self.fullscreen_surface(),
                        Placement::Right {
                            tab: tab.expect("split action requires a tab").id,
                        },
                    ),
                    _ => (self.fullscreen_surface(), Placement::Tab),
                };
                if let Some(surface) = surface {
                    self.move_tool(surface, placement, window, cx);
                }
                return;
            }
            OpenGit => return self.open_extension::<tuty_git::Git>(id, None, window, cx),
            OpenEditor | FindFile | SearchProject => {
                let intent = match command {
                    FindFile => Some(tuty_extension::Intent::Command("files")),
                    SearchProject => Some(tuty_extension::Intent::Command("search")),
                    _ => None,
                };
                return self.open_extension::<tuty_editor::Editor>(id, intent, window, cx);
            }
            NewTab => return self.navigate(Request::NewTerminalTab { workspace: id }, window, cx),
            DuplicateSession => {
                if let Some(session) = self.duplicate_target(target) {
                    self.navigate(
                        Request::DuplicateTab {
                            session: Some(session),
                        },
                        window,
                        cx,
                    );
                }
                return;
            }
            SplitRight | SplitDown => {
                let Some(tab) = tab else { return };
                let tab_id = tab.id;
                if tab.right.is_none() {
                    let placement = if command == SplitDown {
                        Placement::Bottom { tab: tab_id }
                    } else {
                        Placement::Right { tab: tab_id }
                    };
                    self.launch_in(id, placement, window, cx);
                    return;
                }
                let hidden = tab.split_hidden;
                if self.zoomed == Some(tab.focus) {
                    self.zoomed = None;
                    if !hidden {
                        self.restore_focus(window, cx);
                        cx.notify();
                        return;
                    }
                }
                LayoutAction::ToggleSplit { tab: tab_id }
            }
            CloseProject => {
                if let Some(target) = self.layout.as_ref().and_then(|l| l.close_workspace(id)) {
                    self.close_with_extensions(Some(PendingClose::Workspace(target)), window, cx);
                }
                return;
            }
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
            NextWaitingAgent => {
                let Some(surface) = self.next_waiting_agent() else {
                    return;
                };
                LayoutAction::Focus { surface }
            }
            NextTab | PreviousTab => {
                let items = &workspace.tabs;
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
            StackPanes | SideBySide => {
                let Some(tab) = tab else { return };
                LayoutAction::SetSplitAxis {
                    tab: tab.id,
                    axis: if command == StackPanes {
                        SplitAxis::Horizontal
                    } else {
                        SplitAxis::Vertical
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
                    self.close_with_extensions(Some(PendingClose::Single(target)), window, cx);
                }
                return;
            }
            MoveToTab | MoveLeft | MoveRight | MoveTop | MoveBottom => {
                let Some(surface) = target.surface else {
                    return;
                };
                let placement = match command {
                    MoveToTab => Placement::Tab,
                    _ => {
                        let Some(tab) = target.tab else {
                            return;
                        };
                        if matches!(command, MoveLeft | MoveTop) {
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

#[derive(Debug, PartialEq, Eq)]
pub(super) enum ReopenTab {
    Live(UndoId),
    NewShell(RecentId),
}

// The cached layout can outlive the grace period. Decide at activation,
// never retry a live undo as a new shell if it expires in transit.
fn reopen_target(
    close: Option<&UndoableClose>,
    recent: Option<RecentId>,
    now: SystemTime,
) -> Option<ReopenTab> {
    if let Some(close) = close.filter(|close| close.undo_expires > now) {
        return Some(ReopenTab::Live(close.id));
    }
    recent.map(ReopenTab::NewShell)
}

fn adjacent<T>(items: &[T], current: impl Fn(&T) -> bool, backwards: bool) -> Option<&T> {
    let i = items.iter().position(current)?;
    let delta = if backwards { items.len() - 1 } else { 1 };
    items.get((i + delta) % items.len())
}

#[cfg(test)]
mod tests {
    use super::{Builtin, Command, LayoutAction, Request, WorkspaceView, settings};
    use crate::workspace::connection::Connection;
    use gpui_kit::base::Root;
    use gpui_kit::{AppContext, TestAppContext};

    #[test]
    fn cached_undo_switches_to_recent_at_the_service_deadline() {
        use super::{RecentId, ReopenTab, SystemTime, UndoableClose, reopen_target};
        use std::time::Duration;
        let deadline = SystemTime::UNIX_EPOCH + Duration::from_secs(10);
        let close = UndoableClose {
            id: Default::default(),
            undo_tab: Default::default(),
            undo_title: "Build".into(),
            undo_count: 1,
            undo_expires: deadline,
        };
        let recent = RecentId::new();
        let target = |now| reopen_target(Some(&close), Some(recent), now);
        assert_eq!(
            target(deadline - Duration::from_nanos(1)),
            Some(ReopenTab::Live(close.id))
        );
        assert_eq!(target(deadline), Some(ReopenTab::NewShell(recent)));
        assert!(reopen_target(Some(&close), None, deadline).is_none());
    }

    #[gpui_kit::test]
    fn only_one_workspace_picker_until_cancel_or_selection(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (connection, requests) = Connection::for_test();
        let mut host = None;
        let window = cx.add_window(|w, cx| {
            settings::Startup::for_test().install(w, cx);
            let entity =
                cx.new(|cx| WorkspaceView::with_connection(Default::default(), connection, w, cx));
            host = Some(entity.clone());
            Root::new(entity, w, cx)
        });
        let host = host.unwrap();
        for selection in [None, Some(std::path::PathBuf::from("/tmp"))] {
            cx.update_window(window.into(), |_, w, cx| {
                host.update(cx, |v, cx| {
                    v.connected = true;
                    assert!(v.available(Builtin::OpenProject, cx));
                    v.perform(Builtin::OpenProject, w, cx);
                    v.perform(Builtin::OpenProject, w, cx);
                    assert!(!v.available(Builtin::OpenProject, cx));
                });
            })
            .unwrap();
            assert!(cx.did_prompt_for_paths());
            cx.simulate_path_prompt_response(|_| selection.clone().map(|p| vec![p]));
            cx.run_until_parked();
            assert!(!cx.did_prompt_for_paths());
            if let Some(path) = selection {
                assert!(
                    matches!(requests.try_recv(), Ok(Command::Request { request: Request::Layout(LayoutAction::CreateWorkspace { root, .. }), .. }) if root == path)
                );
            }
            assert!(requests.try_recv().is_err());
        }
    }
}
