# Architecture

## Decisions

Tuty is a native Rust application for macOS. The application owns the workspace API while independent terminal processes own running shells.

```text
tuty (CLI) ── local socket ── tuty-app (GPUI)
                                  │
                             tuty-workspace
                         layout, commands, hooks
                                  │
                         tuty-session per terminal
                          child, PTY, emulator
```

| Crate | Responsibility |
| --- | --- |
| tuty-app | Windows, focus, rendering, local workspace service lifecycle and activation |
| tuty-workspace | Control requests, authoritative layout, persistence, events and hooks |
| tuty-session | Session ownership, private transport and the executable that keeps each terminal alive |
| tuty-terminal | Terminal emulation and conversion to Tuty screen and input types |
| tuty-client / tuty-cli | Local control connection, command parsing and output |
| tuty-protocol | Public local messages, IDs and screen data |

The workspace service runs on a background runtime within the app. It has no GPUI dependency. Requests that need a window use a bounded channel to the UI. A future headless executable can host the same workspace service and launch the same terminal helpers.

Closing a window releases attachments. It leaves the application and its control endpoint available. Command-Q and the system quit request use the same confirmation flow. When Tuty quits it stops the control endpoint and drains accepted workspace operations, settings, Git work and language servers. Terminal owners continue running. Editor and LSP lifetimes follow the GUI.

The workspace window owns [Layouts](workspace.md#layouts) as a separate presentation of ordinary terminal surfaces. A Layout selects which existing terminal views are visible. Its pane focus and dividers are local to the window. It never writes placements to the workspace tree. The service notifies the GUI of explicit project navigation even when the requested tab is already selected. Automatic focus changes during moves and closes leave the Layout open. The runtime keeps the latest view state available when the workspace window reopens and drains queued saves on quit.

## Command palette

The palette is a window-level search field available from any surface, including fullscreen tools. One query searches built-in actions, extension commands, user commands, workspaces and tabs across workspaces. For example, typing `build` can find a tab named Build in another project and a user command named Build release.

- **Registry.** The app registers commands by stable ID with a display title, search aliases, availability in the current context and a handler. The palette, menus and keybindings invoke the same actions. Extensions contribute commands through the host.
- **Navigation.** Derive live results from the workspace tree. Selecting a tab activates its workspace and tab. Resolve targets by ID and refresh stale results if a target disappears.
- **Execution.** Capture the originating workspace and focused surface before the search field takes focus. Recheck availability on invocation. Handle view actions locally and route server operations through the same requests as the CLI. Keep search text out of the shell.
- **Customization.** Load [user commands](automation.md#user-commands) from trusted configuration. Give them the same search and keybinding support as built-ins.

See [keyboard interaction](design.md#keyboard-interaction) for focus and selection behavior.

## Session lifecycle

1. Opening Tuty starts one workspace owner for its runtime. `tuty open` can start the app. Other CLI commands connect to a running app.
2. The workspace service starts one helper per terminal and saves the surface-to-session binding. Each helper keeps reading its PTY when the application is closed.
3. On startup the workspace service reconciles saved bindings with the private session records before returning the tree. Live sessions keep their IDs. An unavailable owner retains its ID until its loss can be established. A replacement shell receives a new ID.
4. An attachment provides the current screen and scrollback. A stale display resynchronizes from a snapshot. Mutating operations with an uncertain response are never replayed automatically.
5. Closing a tab and explicitly terminating a terminal end the identified processes. A natural exit leaves a final screen and status for the workspace to retrieve.
6. Dashboard requests a bounded viewport sample over a read-only connection. Thumbnails fit the sample width, showing rows near the cursor for shells and fitting both axes for alternate screens. The workspace window retains its controlling attachments and defers PTY resize while Dashboard is open.

## Terminal boundary

The helper tracks OSC 7501 status and verifies OSC 7577 resume reports against a per-PTY token and foreground process identity. A managed launcher can refine a native Working report with a between-turn flag over a private connection bound to the session ID, PTY token and live foreground process identity. The helper owns the flag and withdraws it on disconnect. Metadata subscribers receive the latest status revision and live conversation binding even without a display. Only the workspace service resolves a thread to a unique session. The binding is transient and never grants control. See [agent status](automation.md#agent-status).

Each helper owns one instance of [alacritty_terminal](https://github.com/alacritty/alacritty/tree/master/alacritty_terminal). Keep engine-specific grid, parser and event types inside the terminal module. Expose Tuty-owned screen data, input, resize and terminal events. GPUI draws the cells. Handle terminal protocol replies in the session helper so programs can run unattended.

The terminal adapter uses `terminput` for xterm input encoding and applies Alacritty’s negotiated input modes before writing to the PTY. When a program requests Kitty keyboard disambiguation (flag 1), the adapter sends `CSI 13;2u` for Shift+Enter. In Codex this inserts a newline while Enter submits the message. The helper tracks the flag separately on the normal and alternate screens. It leaves keyboard queries unanswered because it only implements this one key combination. Without the flag, Shift+Enter keeps the usual Enter behavior.

The workspace grants the same exclusive controlling attachment to either the GUI or a public client. The GUI opens two private Unix streams directly to the selected helper. One carries ordered JSON input batches, resize and palette commands with acknowledgements. A wakeup socket interrupts the PTY wait. Only an explicit queue rejection permits a bounded retry. The other stream carries absolute scroll offsets and display frames. A blocked display writer holds no emulator lock and cannot delay input acknowledgements.

Display frames contain a JSON header and binary rows. After the initial snapshot, the helper projects damaged rows and the GUI shares unchanged rows between frames. A missing base revision requests a fresh snapshot. During sustained output the helper coalesces updates at up to 120 Hz. The UI consumes the latest decoded frame. The public JSON screen API stays available for automation.

Terminal find debounces edits and coalesces output revisions into one background search at a time. Navigation uses the last completed count while output continues. For a history match the helper returns the selected viewport with the spans from the same revision, so new lines cannot move the text out from under its highlight. Closing find returns to the live display stream.

A separate metadata subscription per session updates the workspace cache even when a hidden pane has no display stream. Title, status and progress changes wake the workspace without rendering the hidden terminal. Each terminal helper orders OSC 9;4 and CLI writes under the same state lock. Its metadata stream waits on the next change or the monotonic expiry deadline. The workspace projects snapshots by session and revision, so late metadata cannot undo a newer control write. Only a live control acknowledgement may enqueue a progress hook. No progress state is written to disk.

This changes the private helper protocol. Restart Tuty and create fresh terminal sessions for the new build. Older development helpers cannot serve live attachments from this version. Finish any work in them before closing those tabs. Reopening the GUI on the same version preserves live sessions.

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

Measure presentation latency on a physical display under sustained load separately from the [hidden-window input and paint checks](terminal-prototype.md).
