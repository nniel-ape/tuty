# Workspace model

A window shows a collapsible tree of workspaces and their main tabs in the left sidebar. A project with no saved fold state starts collapsed and opens the first time the workspace window shows it as the active project. That expansion is saved across restarts, as are explicit collapses and expansions. Creating a terminal tab with the project’s **+** button or **New Terminal Tab** (⌘T) expands that project, saves the expansion and reveals the selected tab once the shell starts. Selecting a tab opens its workspace and focuses that tab’s active pane, including when its project is collapsed in the sidebar. Each workspace has one project root for file navigation, Git and language services. Shells can change directory independently.

```text
Window
└── Workspace
    ├── Main tabs
    │   ├── Build    [Terminal A | Terminal B]
    │   ├── Source   [Editor]
    │   └── Review   [Terminal C | Git]
    └── Fullscreen tools
```

## Identity and placement

A **session** owns a running terminal environment in an independent session process. A **surface** is an instance of content that can be placed in the UI. A terminal surface refers to a session. Editor and Git surfaces need no PTY.

Workspaces, tabs, surfaces and sessions have stable IDs. A pane position is a location, unsuitable for addressing a moving session. Moving an instance changes its placement while preserving identity, selection, cursor and unsaved edits.

Each main tab has a layout tree. A leaf holds a surface. A split stores direction, size ratio and two children. Expose one surface or two resizable panes, side by side or stacked. Hiding a split shows its focused surface and keeps the other surface and session available. Selecting the hidden pane while maximized shows it without expanding the split. Nested splits remain reserved for later.

## Layouts

Choose **New Layout** from the **+** at the bottom of the sidebar or the command palette. Name the empty Layout and press Enter. Layouts appear above projects. The title bar shows the Layout name while each pane header identifies its project. Click a Layout to reopen it, double-click to rename it or right-click for **Close Layout**. The **+** beside a project still creates a tab in that folder.

Use **Add Terminal** to search running terminals by project, title, directory or session ID. Both sides of a hidden split are available. Highlight a result to see its live preview, then press Enter or click to select it. Escape cancels. The picker reads a bounded viewport sample without taking control or sending keystrokes to a shell.

- Click a pane to type. Its project supplies the context for New Terminal Tab, Editor and Git. These commands hide the destination’s Scratch panel and preserve its shell. An empty Layout uses the current project.
- Use the pane’s **+** to add a terminal to the right or below, up to four terminals. Drag a divider to resize or double-click to balance.
- The **…** menu offers **Replace Terminal…**, **Open Original** and **Remove from Layout**. Canceling replacement leaves the original in place. Removing the last pane leaves an empty Layout.
- Control-Tab includes Layouts alongside recent tabs in the global list. A Layout and its original tab are separate destinations even when they show the same terminal. Command-W closes the Layout and leaves the original tabs and sessions running.

A Layout references each terminal by surface and session ID. A terminal may appear once per Layout and in several Layouts. Moving it updates its project and tab in the Layout. Closing a tab or group in the sidebar keeps the Layout open. Closing a source or starting a replacement shell leaves a **Source closed** placeholder. If that pane had focus, choose another pane or replacement explicitly before typing. Tuty saves the ordered list, names, references, divider sizes, active Layout and last focused pane in `layouts.json` beside the runtime socket. This file contains no previews, directories or terminal buffers. A save error shows a notice in the window. Closing the workspace window releases its attachments. Dedicated session windows keep their own exclusive attachments.

## Fullscreen tools

A workspace has one list of tabs. Editor and Git each open as a fullscreen tool inside the window by default. The title bar shows the tool and a return button. Switching between fullscreen tools keeps the same return point.

- Invoke the active fullscreen tool again or use the return button to restore the previous tab and pane.
- Use **Move to Tab** or **Move to Split** in the title bar to place the live tool beside ordinary workspace surfaces. Use **Show Fullscreen** on a placed tool to move it back.
- Invoking a tool placed in a tab or split focuses that instance. Moving it keeps the surface ID and live state.
- Switching projects preserves each project's fullscreen context for the life of the window. Closing the window releases that presentation state.
- Dragging a sidebar row reorders the entire tab within the project. Its split ratio and both surface bindings stay with it.

## Scratch and Quick Terminal

**⌘J** opens Scratch Terminal above the current workspace view, including Editor and Git. Hide it with the same shortcut, **Command-W** or the panel button. Drag its top edge to resize it. **Terminate Scratch Terminal** stops the selected process using the usual session confirmation. **Move to Tab** gives its live surface and shell to the current workspace. The next Scratch invocation creates a new shell for that scope.

Settings offers Application, Workspace and Tab scope. Workspace is the default. Changing the scope selects the corresponding session slot. When a project or tab closes, its Scratch session is detached and remains available through the session list. A hidden Scratch can reconnect to its live session when the app reopens.

Quick Terminal uses a separate floating window and an independent application-wide session. Use **⌃⌥Space** while Tuty is running or select **Quick Terminal** in the command palette. Settings offers an alternate shortcut and a disabled option. Hiding the window releases its attachment and keeps the shell available.

## Dashboard

Open **Dashboard** from the title bar or with **⌥⌘0**. Each ordinary pane has a separate card, including both halves of a collapsed split. Left/Right and Top/Bottom labels follow layout order regardless of the split ratio. Automatic titles follow each pane separately. Search matches a pane’s own terminal title even when it shares a custom tab name or context with another pane. Click a project heading to collapse its section or use the Dashboard project list to jump to a pane.

The workspace menu starts at **All Workspaces** or the active workspace according to Settings → Dashboard. Pick a workspace to enlarge its previews. Scope follows the chosen workspace ID and returns to All Workspaces if that workspace disappears. Filtering and search leave the active workspace untouched.

**Needs Attention** includes notifications and agents reporting Waiting or Failed. Toggle **Agents** for a compact list ordered with waiting agents first. Each row uses the tab context, terminal title or tab name as the task and shows the project, pane position and reported state. **Seen** measures how long this window has observed the waiting report. The actual start time is unknown. A changed report or disconnection restarts observation. Use the state filters or search by task, project, pane or activity.

Hover a preview or use Up and Down to highlight a pane. Page Up and Page Down move through the results by larger steps. Click a preview or press Enter to open the pane. Opening a pane hides the destination's Scratch panel and preserves its shell. Escape restores the previous context.

Dashboard reads bounded samples of the current viewports while terminal sessions keep running. Keyboard input stays in Dashboard until a pane is selected. Resizing Dashboard leaves attached PTYs at their existing sizes until the workspace view returns.

## Opening and closing workspaces

Choose **Open Workspace…** (⌘O) to select a folder. Repeating the command while the folder picker is open leaves the existing picker in place.

Command-click a sidebar tab to toggle it in the selection without switching terminals. Command-Shift-click adds the range from the last selected or clicked tab, including rows in other expanded projects. A split counts as one tab. A plain click or Escape clears the selection. Escape still reaches the focused terminal. Reordering keeps the selection, while collapsing a project removes its hidden rows.

Right-click a selected row and choose **Close N Tabs** to close the group. Other commands, shortcuts and close buttons keep their single targets. Tuty checks unsaved edits and busy terminals before closing any tab. Canceling or changing a targeted tab’s workspace, panes or session bindings cancels the group close. If all selected tabs contain only bound terminals, one **Undo** restores the whole group with its original sessions.

Right-click a workspace in the sidebar and choose **Close Workspace** to close its tabs and fullscreen tools, even when another workspace is active. Tuty checks unsaved edits and asks once about busy terminal sessions. Canceling keeps the workspace open. A change to the targeted tabs, tools or session bindings cancels the close. After the layout is saved, Tuty stops the closed tabs’ terminal sessions. Scratch sessions detach as described above. Closing the last workspace leaves the window open.

## Terminal search

Command-F opens a literal search of the active terminal. Use Aa for case-sensitive matching, Command-G or Enter for the next result, and Shift for the previous one. Escape returns focus at the selected scroll position. Search is limited to the active screen in alternate-screen programs. Live output invalidates old results and search resumes after output settles.

## Closing terminals

| Action | Result |
| --- | --- |
| Click **×**, middle-click a tab or choose **Close Tab** | Remove the tab. Live terminal-only tabs have a 10-second undo period before their sessions stop |
| Choose **Close Pane** in a split | Stop only the selected pane's session and expand the remaining pane |
| Choose **Terminate Session…** | Stop the session and keep its last screen in place with a **Restart Shell** action |
| Hide a fullscreen tool, switch tabs or close the window | Keep the tabs and their processes available |

On macOS, the session owner checks the shell, its foreground process group, pending input and child processes. An idle interactive shell or an exited process can close immediately. A foreground command, a background job or an uncertain result opens a confirmation dialog. **Cancel** has initial focus. **Escape** also cancels. This check is a snapshot of local process activity. It cannot detect unsaved work inside a program or guarantee the state of remote jobs.

The workspace service validates the workspace, placement, surface IDs and bound session IDs again on confirmation. Changing targets or failing to save the layout cancels the close before any stop signal is sent. Moving or hiding a terminal preserves its identity.

Command-W closes the focused pane or a single-pane tab. Option-Command-W closes the entire tab. Shift-Command-W closes the window without stopping sessions. Inside a tool or overlay, Command-W dismisses the active item first.

## Reopen and restore

Closing a terminal-only tab shows **Undo** with the tab title and current shortcut (Shift-Command-T by default). The bar shows how much of the 10-second grace period remains. You can keep typing in the active terminal. Undo restores the latest eligible close, including both panes of a split. If another close is still eligible, its original countdown resumes on screen. Closing an individual pane or an extension has no grace period.

**Undo** only targets the displayed close. Once the grace period expires, **Reopen Tab with New Shell** uses the saved directories and starts new shells. The same shortcut invokes this command if the deadline has already passed when you press it. A live Undo that expires in transit never starts a new shell.

When the window closes, its terminal attachments are released. Reopening the window reconnects to the saved workspace and live sessions. The split ratio, selected tab, and focused pane are stored by the workspace service.

Tuty checkpoints the terminal's current working directory. Reopening the app reconnects to live session owners and keeps their IDs. If a session is lost, its surface can start a new shell in the saved directory or the workspace root. The replacement gets a new session ID. If the owner disappears without a final screen, **Restart Shell** becomes available once Tuty confirms the loss. The previous child may still be running. Tuty tracks its unconfirmed exit separately, and input for the old ID cannot reach the replacement. A naturally exited session retains its final viewport for reading and copying. Earlier scrollback is available while its terminal owner is running. Closing the terminal releases the saved viewport.

## Project configuration

A project starts with a working shell. Its project preferences are read in the background before a new Editor or Git tool can open. To share interface preferences, place an optional `.tuty/config.toml` in its root.

```toml
[workspace]
name = "Poll Backend"
icon = "server"
color = "#7895CB"

[extensions]
enabled = ["editor", "git"]

[extensions.editor]
display = "icon"
exclude = ["vendor", "tmp"]

[extensions.git]
display = "status"

[extension_bar]
position = "bottom"
leading = ["git", "editor"]

[scratch]
scope = "workspace"
directory = "."
```

Tuty applies built-in defaults, application settings, the project file and personal project overrides in that order. Personal overrides are saved outside the repository. Open **Settings → Workspaces** to override enabled extensions, the bar position or Scratch scope for the project from which you opened Settings. **Customize Extension Bar…** edits the application layout by default. Choose **This Project** for a personal layout. **Use Global Layout** removes this folder’s personal layout and position. Setting the bar position to **Inherit** keeps that item layout and restores the configured edge. The display name, icon and color apply to workspace navigation. Editor and Git can be enabled per project. Use `[extensions.usage-limits]` for the display and visibility of the application-wide Usage Limits item.

Editor exclusion paths are relative to the project and apply to the tree, Quick Open and project search. Scratch starts in the configured directory on its first launch, provided the directory exists inside the project. Changing the setting keeps the existing session and its working directory. Changes to `.tuty/config.toml` are reapplied while Tuty runs. An invalid file shows an error and keeps the last valid project settings. Removing it restores inherited values.

A project file configures presentation and capabilities. User commands and hooks come from the separate user configuration described in [Automation](automation.md). Disabling an extension prevents new instances from opening. An existing instance remains available until its normal checked close.

## Keyboard navigation

Control-Tab visits recent tabs across all workspaces. In Settings → Keybindings, enable **Current workspace only** to limit the list. Control-Command-Tab selects workspaces. Hold Control, use Shift to reverse, then release Control to switch or press Escape to cancel.

Choose **Split Right** or **Split Down** from the title bar or + menu. Command-D creates a right pane or toggles the existing split. **Show Split** also exits pane zoom. Use **Stack Panes** or **Arrange Panes Side by Side** to change direction while preserving focus, visibility, ratio and both sessions. Option-Command-Left/Right focuses a side in columns and Option-Command-Up/Down focuses a pane in rows. Shift-Command-Return temporarily zooms the focused pane. Shift-Command-[ and ] step through tabs, Command-1 through 9 picks a tab in the current project, and Control-Command-Up/Down cycles projects.

Command-Plus, Command-Minus and Command-0 adjust or reset the temporary terminal font size in this window. Command-K clears output and scrollback, retaining the current input line. Alternate-screen programs are unaffected.

Command-[ and Command-] revisit up to 200 confirmed pane visits in the window. Closed panes are skipped. A new visit after going back discards the forward path.
