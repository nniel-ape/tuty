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

The workspace window combines native macOS window controls, the current workspace and session, and icon actions in a 32 px title bar. Each icon shows its own tooltip after 500 ms of hover. Moving to a neighbor dismisses the previous hint and restarts the delay. Main tabs live in the resizable sidebar. Drag its right edge to resize it. Use the title bar sidebar button or **Toggle sidebar** in the command palette to hide or show it. Hover a project row to add a terminal tab directly to that project. Below 350 px the sidebar temporarily hides to keep the terminal accessible. A tab launched without a name displays its live title when available. Explicit names, including `Terminal`, stay fixed.

**Tuty → Settings…** or **⌘,** opens a modal in the current window. **Done** or **Escape** returns focus to the current terminal. Changes apply immediately. **Reset to Defaults** resets all three sections.

- **General** controls local scroll speed, optional right-click paste, workspace row expansion and confirmation before terminating a process. Skipping confirmation requires an explicit opt-out both in the current window and on disk. Terminal mouse reporting takes precedence over local actions unless Shift is held.
- **Appearance** controls System, Light or Dark mode, a theme for each appearance, interface and terminal fonts, terminal colors, line height, padding and cursor, sidebar density and inactive pane dimming. Default sizes are 15 px for the system interface font and 14 px for Menlo. Terminal line height is a percentage with a minimum based on font metrics.
- **Interface** controls title bar and sidebar actions, labels, icons and activity indicators. Hiding an action leaves its palette command available.

Preferences are written atomically to `~/Library/Application Support/Tuty/settings.toml` under `[general]`, `[appearance]`, `[terminal]` and `[interface]`. The development build starts with fresh settings. It leaves the old `appearance.toml` untouched. Set `TUTY_SETTINGS` to isolate test settings.

## Theme files

At launch Tuty reads [Zed theme families](https://zed.dev/docs/extensions/themes) from JSON files (including comments and trailing commas) directly inside the following folders.

- `~/Library/Application Support/Tuty/themes/`
- `~/.config/zed/themes/`
- `~/Library/Application Support/Zed/extensions/installed/*/themes/`

No Zed installation or extension code is required. Search by theme name or source. Selecting a theme previews it live. Terminal colors inherit the active theme unless a separate theme is selected. Missing roles use the matching built-in palette. Invalid files are skipped with a diagnostic. The importer covers UI colors, terminal foreground, background, normal and bright ANSI colors, cursor and selection. Syntax highlighting and icon themes are outside this mapping.

Explicit RGB colors and palette entries set by terminal programs retain their values. The controlling view sends the default palette to the server for terminal color queries. Use matching builds of the GUI, server and CLI. Wire protocol version 3 adds whole-tab moves, tab closure and first-shell creation. Finish running work before manually restarting a server from an older build.
