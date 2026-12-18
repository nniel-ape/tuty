# Workspace model

A window shows a collapsible tree of workspaces and their main tabs in the left sidebar. Selecting a tab opens its workspace and focuses that tab’s active pane. Each workspace has one project root for file navigation, Git and language services. Shells can change directory independently.

```text
Window
└── Workspace
    ├── Main tabs
    │   ├── Build    [Terminal A | Terminal B]
    │   ├── Source   [Editor]
    │   └── Review   [Terminal C | Git]
    └── Shared overlay
        └── Tab strip  [Editor] [Git] [Terminal D]
```

## Identity and placement

A **session** owns a running terminal environment on the server. A **surface** is an instance of content that can be placed in the UI. A terminal surface refers to a session. Editor and Git surfaces need no PTY.

Workspaces, tabs, surfaces and sessions have stable IDs. A pane position is a location, unsuitable for addressing a moving session. Moving an instance changes its placement while preserving identity, selection, cursor and unsaved edits.

Each main tab has a layout tree. A leaf holds a surface. A split stores direction, size ratio and two children. Expose one surface or two resizable side-by-side panes in v1. Reserve nested and vertical splits for later.

## Shared overlay

One overlay belongs to each workspace and covers the content area beneath the title bar, including the sidebar. Its tab strip can show single panes and existing splits. Any surface can occupy a main tab, either pane or an overlay tab.

| Action | Result |
| --- | --- |
| Show overlay | Remember the focused main pane and focus the selected overlay tab |
| Switch overlay tabs | Keep previous instances open, including dirty buffers |
| Hide overlay | Return focus to the remembered pane or the active tab's remaining pane |
| Switch main tabs | Hide the overlay and focus the selected main tab. Retain all overlay tabs |
| Switch workspaces | Preserve the outgoing workspace's layout, active tabs and focus for return |
| Drag a tab | Reorder it within its list, or drop it on **Move to Overlay** or **Move to Workspace** to move the entire tab within its own project. Both panes of a split keep their sessions and layout |
| Move a surface | Reparent the existing instance and collapse an empty split or remove an empty tab |

Hiding and moving do not request closure. Explicit close goes through the surface's close handler. Allow users to save, discard or cancel when edits would be lost. Keep terminal termination distinct from GUI disconnection.

See [extensions](extensions.md) for lifecycle responsibilities and [automation](automation.md) for stable addressing.

## Reopen and restore

When the window closes, its terminal attachments are released. Reopening the window reconnects to the saved workspace and live sessions. The split ratio, selected main and overlay tabs, and focused pane are stored by the server.

On macOS, the server periodically saves the local terminal process’s current working directory. After the server restarts, visible terminal surfaces start new shells in their saved directories as you open their tabs. A new process receives a new session ID. When a saved directory is missing, a new shell starts in the workspace root if it is available. Closed panes can still be opened by session ID until the server exits.
