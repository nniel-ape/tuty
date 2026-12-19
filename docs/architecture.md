# Architecture

## Decisions

Build a standalone Rust application on stable Rust in a Cargo workspace. Target macOS first. Keep window-system integration in the GUI and platform-specific process handling behind the server boundary.

```text
tuty-app (GPUI)                 tuty-cli (tuty)
        |                              |
        +------- local IPC ------------+
                       |
                  tuty-server
                  |          |
              workspace   sessions
                state     PTY + emulator
                              |
                         shell / TUI
```

These names describe responsibilities. The final crate graph is open.

| Owner | Responsibilities |
| --- | --- |
| tuty-app | Windows, rendering, input, focus, commands, themes, surface views, Editor, LSP and Git |
| tuty-server | Session processes, terminal state, authoritative workspace structure, persistence, events and hooks |
| tuty-cli | Resolve command targets, send requests and format results or stream events |

The server records placement and restorable metadata. The GUI owns live view objects and reports changes to restorable layout and focus. Moving a view preserves its in-memory state. GUI restart guarantees apply to terminal sessions. Editor and LSP processes may stop with the GUI. Recovery of unsaved buffers after a crash is outside this guarantee.

On macOS, a system quit request and **⌘Q** use the same close flow. A canceled prompt retains the window and its language servers. Once the window closes, Tuty drains pending settings writes and accepted Git operations and waits for language servers, including those retiring after a restart. Shell sessions remain on the server. GPUI 0.3 exposes only a late quit notification, so the app adds the optional `applicationShouldTerminate:` method to the GPUI delegate before launch. System Apple events receive an asynchronous reply. A direct GPUI termination call returns to the main queue first, allowing the close action to run before Tuty reissues termination. Revisit this bridge when upgrading GPUI. Forced termination cannot run the close flow.

## Command palette

The palette is a window-level search field available from any surface, including the workspace overlay. One query searches built-in actions, extension commands, user commands, workspaces and tabs across workspaces. For example, typing `build` can find a tab named Build in another project and a user command named Build release.

- **Registry.** The app registers commands by stable ID with a display title, search aliases, availability in the current context and a handler. The palette, menus and keybindings invoke the same actions. Extensions contribute commands through the host.
- **Navigation.** Derive live results from the workspace tree. Selecting a main tab activates its workspace and tab. Selecting an overlay tab also reveals its overlay. Resolve targets by ID and refresh stale results if a target disappears.
- **Execution.** Capture the originating workspace and focused surface before the search field takes focus. Recheck availability on invocation. Handle view actions locally and route server operations through the same requests as the CLI. Keep search text out of the shell.
- **Customization.** Load [user commands](automation.md#user-commands) from trusted configuration. Give them the same search and keybinding support as built-ins.

See [keyboard interaction](design.md#keyboard-interaction) for focus and selection behavior.

## Session lifecycle

1. On first use, the GUI or CLI connects to the local server, starting it if absent. Concurrent clients must converge on one owner.
2. The server allocates a PTY, launches the child and feeds output into an emulator even with no GUI attached. The GUI sends input and size changes to the server.
3. On attachment, send the current screen, cursor, modes and a consistent starting point for updates. Make scrollback available on request. Resynchronize from a snapshot if updates are lost.
4. Disconnecting a client leaves the session running. Explicit session termination ends the process. Report natural exit and its status to clients.
5. On server loss, show disconnected state and reconcile session IDs before accepting input again. Persisted layout and directories can seed new sessions after reboot. Never present a replacement shell as a surviving process.

## Terminal boundary

Start with [alacritty_terminal](https://github.com/alacritty/alacritty/tree/master/alacritty_terminal). Keep engine-specific grid, parser and event types inside the terminal module. Expose Tuty-owned screen data, input, resize and terminal events. GPUI draws the cells. Handle terminal protocol replies on the server so programs can run unattended.

The terminal adapter uses `terminput` for xterm input encoding and applies Alacritty’s negotiated input modes before writing to the PTY. Kitty keyboard negotiation is deferred.

Keep this boundary small. A future Ghostty experiment should be possible without changing workspace placement or CLI addressing. No second implementation is required in v1.

## Proposed engineering defaults

| Area | Starting choice |
| --- | --- |
| Background work | Tokio for the server and asynchronous services |
| Local transport | Unix domain sockets restricted to the current user |
| Control messages | Serde and JSON for requests, responses and events |
| Configuration | User-owned TOML |
| Persistence | Atomic JSON file for the workspace tree and restorable directories |
| Code tools | Tree-sitter highlighting and LSP over stdio |
| Git | System Git CLI with user configuration and credentials |

## Open questions

Measure snapshot and incremental update costs separately from control traffic. Choose screen encoding, batching and slow-client handling from the [stage 0 results](roadmap.md). A slow or absent GUI must never block PTY draining. Pin mutually compatible GPUI and editor dependencies after a working build. Record versions and measurements alongside the decision.
