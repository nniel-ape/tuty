# Design language

Use [Zed](https://zed.dev/) as the reference for proportion, typography, density, interaction and visual hierarchy. Build shared GPUI components for Tuty.

## Layout and attention

- Show a collapsible workspace tree in the left sidebar, with each workspace’s main tabs and compact activity indicators. Highlight the visible tab and reveal its branch when navigating across workspaces.
- Keep the work area focused on content. Use a fine draggable divider between panes and a clear focus indicator.
- Give fullscreen tools the workspace area beneath the title bar. Show a return button with the previous tab name.
- Use restrained typography, small gaps and thin separators. Reserve accent colors for selection, focus and meaningful state changes. Pair important colors with text or icons.

## Shared components

Define tokens for surfaces, foregrounds, borders, accent and status colors, type sizes, spacing and row heights. Use the same tabs, lists, menus, tooltips, buttons and focus treatments in the application and native extensions. Tune exact values against working screens.

### Terminal progress

A collapsed workspace shows how many panes need attention, including hidden split panes. Each pane counts once, with visible Waiting and Failed indicators taking precedence over a notification. Hover the count for a breakdown.

Show a thin progress track under each reporting pane in the sidebar. Use the theme accent for percentages, a warning color and pause icon for pauses, and a danger color and triangle for errors. Move a short segment only while an indeterminate bar is visible. Keep notifications ahead of status text and show progress independently. Dashboard labels and accessible descriptions include the state and available percentage. See [Terminal progress](automation.md#terminal-progress).

## Keyboard interaction

Terminal Paste (⌘V, the context menu or enabled right-click paste) inserts copied files as shell-quoted paths, otherwise plain text, otherwise an image as a local PNG path. Tuty leaves private PNG files in the system temporary directory for the receiving program to read after the window closes. Pasting does not upload files to remote hosts.

Open the [Command Palette](architecture.md#command-palette) with a configurable shortcut. Show a compact floating search field above the current view, preserving the active surface.

With an empty query, show up to five recently invoked commands that are available in the current context. Tuty remembers invocations from the palette, menus and shortcuts across restarts. On an empty query, use an arrow key or click a row to choose a command. Use fuzzy matching for typed queries. Label results by kind, show workspace names for duplicate tab titles and display assigned shortcuts beside commands. Arrow keys move the selection without changing the workspace. Enter activates the selected result. Escape restores the original focus without sending keystrokes to the terminal.

Type a terminal title or part of its current directory to find an individual pane, even under a custom tab name. The result identifies the project, tab and split side. **Go to Next Waiting Agent** visits other waiting panes in workspace, tab and split order, wrapping at the end. It is available when another pane is waiting, even if its indicator is hidden. A confirmed jump to a specific pane hides Scratch at the destination and leaves its shell running.

Support keyboard navigation across workspaces, tabs and panes. Route ordinary typing to the focused surface. Preserve terminal shortcuts unless an application binding explicitly handles them.

While a terminal has focus, Tab and Shift-Tab go to the running program. Suppress inherited UI shortcuts and chord prefixes in the terminal context during startup, before registering Tuty actions. Keep Command shortcuts, explicit user bindings, the Control-Tab switchers, Shift-PageUp/PageDown for scrollback and Shift-F10 for the context menu. Normal focus traversal applies outside the terminal.

Command-Backspace sends Control-U to the running program. In zsh's default Emacs keymap it clears the current input line.

Review a crowded sidebar, long tab names, a narrow split, a dirty editor and a running agent together. Verify that focus remains obvious, inactive work stays quiet and dismissing a fullscreen tool returns keyboard input to the expected pane.

## Window and settings

The 32 px title bar combines native macOS window controls, workspace and tab names, the sidebar toggle, split controls and tool actions. Double-clicking a draggable area performs the title bar action selected in macOS Desktop & Dock settings. Hover an icon for 500 ms to see its action and shortcut. Moving to another icon restarts the delay. Opening a menu clears the hint.

| Area | Interaction |
| --- | --- |
| Sidebar | Click the icon above the right edge of the workspace list or press **⌃⌘S**. Drag the divider to resize or pull it to the left edge to collapse. The icon follows the divider and the title aligns with the terminal’s first column, including its padding. When collapsed, the icon moves next to the window controls and the terminal spans the window. Tuty saves the last committed width for the settings profile and restores it when reopening the sidebar, the window or the app. Narrow windows temporarily constrain or hide the sidebar. |
| New terminal | Use the **+** on a workspace row to add a tab there. The **+** at the bottom of the sidebar offers a new tab and a right split. **⌘T** adds a tab to the current workspace. |
| Workspace and tab rows | Right-click for actions on the clicked row. Double-click the name to edit it. Enter saves and Escape cancels. **Use Terminal Title** resumes following a live title after a manual rename. |
| Split titles | Automatic titles follow layout order (left then right, or top then bottom), even with a collapsed split. Equal names appear once. Distinct names share a line with a thin divider when they fit. Otherwise each gets its own line and ellipsis as needed. The focused name is brighter, including in inactive rows and in the title bar. Hover for full names and sides. Click anywhere on the title to restore the last focused pane and split visibility, even if the other pane is waiting. Double-click to rename the whole tab. A manual name stays fixed. The title bar keeps both automatic names on one line. |
| Split | **⌘D** opens a right pane or toggles an existing split. The filled half of the title bar icon indicates the focused pane. Click it or press **⌥⌘←** or **⌥⌘→** to switch sides. Drag the divider, press Escape to cancel a drag or double-click to balance the panes. |
| Navigation | **⇧⌘[** and **⇧⌘]** cycle through tabs. **⌃⌘↑** and **⌃⌘↓** change workspace. |
| Terminal | Double-click for a word, triple-click for a line or press **⌘A** to select visible text. Right-click for the local menu. When a program handles the mouse, hold Shift for local interaction. |

During navigation, keep the grid at its final position. Guard the old input target immediately, delay visible progress on slow changes and restore focus once the new target is ready. See [closing terminals](workspace.md#closing-terminals) for close buttons, confirmation and restart behavior.

**⌃Tab** switches recent tabs and Layouts across projects by default. Settings → Keybindings can restrict tab switching to the current workspace. **⌃⌘Tab** opens the workspace switcher. Both highlight the previous item first. While holding Control, press Tab to cycle, add Shift to cycle backwards, or move the pointer over a row to highlight it. Release Control to switch to the highlighted item, click any part of a row to switch immediately, or press Escape to return to the original pane. Each window tracks its own recent visits. Workspaces reopen with their selected tab and focused pane. With fewer than two choices, the shortcut follows normal key handling.

**Tuty → Settings…** or **⌘,** opens a modal in the current window. **Done** or **Escape** returns focus to the active surface. Changes apply immediately. A small **↺** beside a changed preference restores that row’s default. In **Workspaces** it removes the personal override and returns to **Inherit**, even if the override matched the inherited value. **Reset All…** asks before restoring every section to its defaults, including appearance and shortcuts, and removing all personal project overrides. This applies even when search shows only one setting. **Cancel** has initial focus. **Escape** dismisses the confirmation and keeps Settings open.

Choose a section in the sidebar. A chevron opens its subsections. Select one to show just that group, or select its parent again to see the whole section. In narrow windows, the button beside search opens the section list and controls move below their descriptions.

Press **⌘F** to search across section names, setting names, descriptions and workspace commands. Each word must match the same row or its headings. Use **↑** and **↓** to cycle through matching sections, **Enter** to leave search and **Tab** to move through controls. Clear the field with **×**. In the sidebar, **→** expands and **←** collapses the selected section. A check mark identifies a selected option and a ring marks the chosen indicator color.

- **General** controls local scroll speed, optional right-click paste, workspace row expansion and confirmation for **Terminate Session…**. Skipping that confirmation requires an explicit opt-out both in the current window and on disk. Tab and pane close actions always check for running work.
- **Appearance** controls System, Light or Dark mode, a theme for each appearance, the interface font, sidebar density and inactive pane dimming. The interface font defaults to 15 px.
- **Agents** separates [native Codex status and legacy hook removal](automation.md#agent-status) from lifecycle hook instructions for other agents and manages indicator visibility, colors and completion clearing. Choose Hidden, Neutral or Colored independently for each status. Workspace and terminal SVGs use 16 × 16 px boxes. The split or status outline is 13 × 13 px, centered in a fixed 16 × 16 px click target to keep the title in place. Its outline and divider follow the split orientation even when a pane is collapsed. Idle panes stay empty and a lone idle terminal retains its terminal icon. Working defaults to muted blue with a light Sweep along the long axis every 1.2 seconds. Goal active is static violet by default and follows Working visibility and neutral mode. Waiting for input pulses amber. Completed stays green and Failed stays red. Choose None, Pulse or Sweep independently for Working and Waiting. Reduced motion or disabling **Animate indicators** keeps both fills static. Saved colors and visibility modes take precedence. **Restore default indicators** resets colors, modes and animation choices. Hover either half for both pane statuses. Click a half to focus its pane and acknowledge visible completion. Automatic Codex titles omit the leading braille spinner even during startup or when indicators are hidden. The action-required prefix disappears only when the Waiting indicator is visible. Custom tab names stay unchanged. By default visiting a pane clears completion. On typing and Manually are also available. The former `agents.focus` setting has been removed. Use the status icon or **Go to Next Waiting Agent** to switch panes explicitly.
- **Interface** controls title bar and sidebar actions, labels, icons and activity indicators. Hiding an action leaves its palette command available. **Tool transitions** controls the short fades when opening fullscreen tools and returning to the workspace.

For private-use prompt icons missing from the selected terminal font, Tuty uses an installed Nerd Font when available. It prefers a fixed-width symbol face and keeps the selected font's terminal cell dimensions.

Preferences are written atomically to `~/Library/Application Support/Tuty/settings-v2.toml`. Set `TUTY_SETTINGS` to isolate test settings.

## Interface settings

**Settings → Terminal** controls the font, colors, line height, padding and cursor, as well as Scratch scope and the global Quick Terminal shortcut. The terminal font defaults to 14 px Menlo. Terminal line height is a percentage with a minimum based on font metrics. **Settings → Dashboard** controls whether Dashboard initially shows all workspaces or the current workspace. **Settings → Extensions** sets the application defaults for Editor and Git.

From a workspace window, open **Settings → Keybindings**, click a workspace action's shortcut and press a Command or Control combination. Settings checks the workspace's Command Palette and trusted user command shortcuts before assigning the combination. Reset the action to restore its default. Application-level macOS shortcuts and the tab and workspace switcher gestures retain their system bindings. Settings still opens in the originating window.

## Extension Bar

The Extension Bar shows Editor and Git in compact slots. At the bottom it shares a row with the workspace controls, which sit under the sidebar and follow its divider. When the sidebar is hidden, the Extension Bar uses the full width. With the Extension Bar on another edge or hidden, the workspace controls sit below the workspace tree. Right-click an item to change its display or visibility, or hide it. Choose **Customize Extension Bar…** from the panel menu, command palette or **Settings → Extension Bar** to edit the live layout.

**All Workspaces** edits the application layout. Select **This Project** to customize the current folder. Changes apply immediately. **Restore Defaults** resets the application layout. **Use Global Layout** clears this folder’s personal layout and position. Project configuration still applies.

Drag an extension by its grip or name from the palette to the bar or title bar. Drag it back to hide it. Click **…** on its card or the item on the bar for options, including movement commands. Click **+** on a spacing card to append it or drag it to a specific position. Add any number of **Space** (16 px), **Flexible Space** (an equal share of unused space) or **Separator** elements to the extension bar. Right-click a space to move or remove it. In narrow windows spacing shrinks before statuses compact and items move to overflow. **Done** ends customization. Escape cancels a drag or closes the editor.

Click Editor to open its working view. By default, clicking Git opens or focuses the Git view. To see quick actions first, enable **Settings → Extensions → Show Git popup on click**. Choose **Open Git** in the popup for the full view. Press Escape or click outside to dismiss the popup. The command palette and tool shortcuts remain available with the bar hidden. The Extension Bar uses compact display before moving items into overflow. The Title Bar places pinned items in their own group and shares an overflow menu between pinned items and system actions. **Settings → Interface** controls the visibility and order of the system actions.

## Signature themes

Startup and a confirmed **Reset All** select **Tuty Dark**, with a near-black interface (`#0A0A0A`) and a black terminal. **Tuty Porcelain** uses warm `#FFF8EE` for both backgrounds. **Tuty Aubergine** uses smoky plum `#1C181E` with `#221D25` panels. **System** follows the saved light and dark choices. Missing or mismatched interface themes fall back to Porcelain for light mode and Dark for dark mode.

Focused controls use a thin neutral line. Dark and Aubergine use `#F47A42` for the active tab indicator and primary buttons. Links and primary button hover use `#F59869`. Dark uses graphite `#262626` for active rows and `#404040` for text selection. Aubergine uses `#352E39` and `#4A3F4F` respectively. Porcelain retains Tangerine (`#FF621F`), Soft Orange hover (`#FF854D`), dark orange links (`#873400`) and pale plum selection. Sidebar notification text and counts use the link foreground. Command-hover underlines follow the terminal palette. Normal and muted text, links, primary labels and default terminal text target at least 4.5:1 contrast.

**Appearance → Dock icon** defaults to **Follow Theme**. The running app uses **Plum** for dark interfaces and **Orange** for light interfaces, independent of terminal colors. Choosing either icon explicitly pins it across theme changes and restarts. The application bundle uses Plum in Finder.

**Terminal → Colors → Inherit** follows interface changes in open shells. A separate terminal palette stays fixed across interface changes. Programs keep explicit RGB colors.

## Theme files

At launch Tuty reads [Zed theme families](https://zed.dev/docs/extensions/themes) from JSON files (including comments and trailing commas) directly inside the following folders.

- `~/Library/Application Support/Tuty/themes/`
- `~/.config/zed/themes/`
- `~/Library/Application Support/Zed/extensions/installed/*/themes/`

No Zed installation or extension code is required. Search by theme name or source. Selecting a theme previews it live. Terminal colors inherit the active theme unless a separate theme is selected. Missing roles use the matching built-in palette. Invalid files are skipped with a diagnostic. The importer covers UI colors, terminal foreground, background, normal and bright ANSI colors, cursor and selection. Syntax highlighting and icon themes are outside this mapping.

Explicit RGB colors and palette entries set by terminal programs retain their values. The controlling view sends the default palette to the terminal owner for color queries. The bundled CLI uses the local control protocol of the running application.
