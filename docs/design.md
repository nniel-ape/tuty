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

## Appearance settings

Use **Tuty → Settings…** or **⌘,** to choose System, Light or Dark and set independent interface and terminal font families and sizes. The terminal picker shows fixed-width families. Settings apply to open panes as you edit them and are saved in `~/Library/Application Support/Tuty/appearance.toml`. **Reset to Defaults** restores Dark, the system interface font at 16 px and Menlo at 14 px.

Terminal themes color the default foreground, background, cursor, selection and ANSI palette. Explicit RGB colors and palette entries set by terminal programs retain their values. While a themed view controls a session, the server reports its default palette to terminal programs. An older server that sends only RGB snapshots continues to supply the pane colors until a new server starts.
