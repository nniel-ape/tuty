# Design language

Use [Zed](https://zed.dev/) as the reference for proportion, typography, density, interaction and visual hierarchy. Build shared GPUI components for Tuty.

## Layout and attention

- Keep workspaces in the left sidebar. Show the selected workspace and compact agent status, progress or notifications where relevant.
- Place the main tab strip above the work area. Use a fine draggable divider between panes and a clear focus indicator.
- Give the shared overlay its own visible tab strip and nearly all of the work area. Keep enough context visible to show where dismissing it will return.
- Use restrained typography, small gaps and thin separators. Reserve accent colors for selection, focus and meaningful state changes. Pair important colors with text or icons.

## Shared components

Define tokens for surfaces, foregrounds, borders, accent and status colors, type sizes, spacing and row heights. Use the same tabs, lists, menus, tooltips, buttons and focus treatments in the application and native extensions. Tune exact values against working screens.

## Keyboard interaction

Open the [Command Palette](architecture.md#command-palette) with a configurable shortcut. Show a compact floating search field above the current view, leaving the workspace overlay and its tabs intact.

Use fuzzy matching. Label results by kind, show workspace names for duplicate tab titles and display assigned shortcuts beside commands. Arrow keys move the selection without changing the workspace. Enter activates the selected result. Escape restores the original focus without sending keystrokes to the terminal.

Support keyboard navigation across workspaces, main tabs, panes and overlay tabs. Route ordinary typing to the focused surface. Preserve terminal shortcuts unless an application binding explicitly handles them.

Review a crowded sidebar, long tab names, a narrow split, a dirty editor and a running agent together. Verify that focus remains obvious, inactive work stays quiet and dismissing the overlay returns keyboard input to the expected pane.
