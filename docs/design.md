# Design language

Use [Zed](https://zed.dev/) as the reference for proportion, typography, density, interaction and visual hierarchy. Build shared GPUI components for Tuty.

## Layout and attention

- Show a collapsible workspace tree in the left sidebar, with each workspace’s main tabs and compact activity indicators. Highlight the visible tab and reveal its branch when navigating across workspaces.
- Keep the work area focused on content. Use a fine draggable divider between panes and a clear focus indicator.
- Give the shared overlay its own visible tab strip and nearly all of the work area. Keep enough context visible to show where dismissing it will return.
- Use restrained typography, small gaps and thin separators. Reserve accent colors for selection, focus and meaningful state changes. Pair important colors with text or icons.

## Shared components

Define tokens for surfaces, foregrounds, borders, accent and status colors, type sizes, spacing and row heights. Use the same tabs, lists, menus, tooltips, buttons and focus treatments in the application and native extensions. Tune exact values against working screens.

## Keyboard interaction

Open the [Command Palette](architecture.md#command-palette) with a configurable shortcut. Show a compact floating search field above the current view, leaving the workspace overlay and its tabs intact.

Use fuzzy matching. Label results by kind, show workspace names for duplicate tab titles and display assigned shortcuts beside commands. Arrow keys move the selection without changing the workspace. Enter activates the selected result. Escape restores the original focus without sending keystrokes to the terminal.

Support keyboard navigation across workspaces, main tabs, panes and overlay tabs. Route ordinary typing to the focused surface. Preserve terminal shortcuts unless an application binding explicitly handles them.

Review a crowded sidebar, long tab names, a narrow split, a dirty editor and a running agent together. Verify that focus remains obvious, inactive work stays quiet and dismissing the overlay returns keyboard input to the expected pane.

## Window and settings

The 32 px title bar combines native macOS window controls, workspace and tab names, the sidebar toggle, split controls and the workspace overlay. Hover an icon for 500 ms to see its action and shortcut. Moving to another icon restarts the delay. Opening a menu clears the hint.

| Area | Interaction |
| --- | --- |
| Sidebar | Click the icon above the right edge of the workspace list or press **⌃⌘S**. Drag the divider to resize or pull it to the left edge to collapse. The icon follows the divider and the title aligns with the terminal’s first column, including its padding. When collapsed, the icon moves next to the window controls and the terminal spans the window. Reopening restores the previous width. Narrow windows temporarily hide the sidebar. |
| New terminal | Use the **+** on a workspace row to add a tab there. The **+** at the bottom of the sidebar offers a new tab, a right split and an overlay terminal. **⌘T** adds a tab to the current workspace. |
| Workspace and tab rows | Right-click for actions on the clicked row. Double-click the name to edit it. Enter saves and Escape cancels. **Use Terminal Title** resumes following a live title after a manual rename. |
| Split | **⌘D** opens a right pane. The filled half of the title bar icon indicates the focused pane. Click it or press **⌥⌘↑** to switch sides. Drag the divider, press Escape to cancel a drag or double-click to balance the panes. |
| Navigation | **⌥⌘←** and **⌥⌘→** cycle through tabs. **⌥⌘↓** changes workspace. **⇧⌘J** toggles the workspace overlay. Its tab picker also reaches names clipped by the window edge. |
| Terminal | Double-click for a word, triple-click for a line or press **⌘A** to select visible text. Right-click for the local menu. When a program handles the mouse, hold Shift for local interaction. |

During navigation, keep the grid at its final position. Guard the old input target immediately, delay visible progress on slow changes and restore focus once the new target is ready. See [closing terminals](workspace.md#closing-terminals) for close buttons, confirmation and restart behavior.

**⌃Tab** opens a switcher for the current workspace's main tabs, or for its overlay tabs while the overlay is visible. **⌃⌘Tab** opens the workspace switcher. Both highlight the previous item first and cycle through recent items while Control is held. Add Shift to cycle backwards, release Control to switch, or press Escape to return to the original pane. Each window tracks its own recent visits. Workspaces reopen with their selected tab, overlay visibility and focused pane. With fewer than two choices, the shortcut follows normal key handling.

**Tuty → Settings…** or **⌘,** opens a modal in the current window. **Done** or **Escape** returns focus to the current terminal. Changes apply immediately. **Reset to Defaults** resets all three sections.

- **General** controls local scroll speed, optional right-click paste, workspace row expansion and confirmation for **Terminate Session…**. Skipping that confirmation requires an explicit opt-out both in the current window and on disk. Tab and pane close actions always check for running work.
- **Appearance** controls System, Light or Dark mode, a theme for each appearance, interface and terminal fonts, terminal colors, line height, padding and cursor, sidebar density and inactive pane dimming. Default sizes are 15 px for the system interface font and 14 px for Menlo. Terminal line height is a percentage with a minimum based on font metrics.
- **Interface** controls title bar and sidebar actions, labels, icons and activity indicators. Hiding an action leaves its palette command available.

For private-use prompt icons missing from the selected terminal font, Tuty uses an installed Nerd Font when available. It prefers a fixed-width symbol face and keeps the selected font's terminal cell dimensions.

Preferences are written atomically to `~/Library/Application Support/Tuty/settings.toml` under `[general]`, `[appearance]`, `[terminal]` and `[interface]`. The development build starts with fresh settings. It leaves the old `appearance.toml` untouched. Set `TUTY_SETTINGS` to isolate test settings.

## Theme files

At launch Tuty reads [Zed theme families](https://zed.dev/docs/extensions/themes) from JSON files (including comments and trailing commas) directly inside the following folders.

- `~/Library/Application Support/Tuty/themes/`
- `~/.config/zed/themes/`
- `~/Library/Application Support/Zed/extensions/installed/*/themes/`

No Zed installation or extension code is required. Search by theme name or source. Selecting a theme previews it live. Terminal colors inherit the active theme unless a separate theme is selected. Missing roles use the matching built-in palette. Invalid files are skipped with a diagnostic. The importer covers UI colors, terminal foreground, background, normal and bright ANSI colors, cursor and selection. Syntax highlighting and icon themes are outside this mapping.

Explicit RGB colors and palette entries set by terminal programs retain their values. The controlling view sends the default palette to the server for terminal color queries. The GUI, server and CLI use wire protocol version 5 for workspace naming, automatic tab titles and checked terminal closure. Finish running work before manually restarting a server from an older build.
