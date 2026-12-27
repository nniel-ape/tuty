# Automation

See [AGTerm local CLI coverage](agterm-cli.md) for the command-by-command port status.

The running Tuty application owns workspaces, control events and hooks. CLI commands can create a layout and run programs after the last window closes. After Command-Q, use `tuty open` to restart the workspace API. Terminal helpers keep running across application exits.

## Script a layout

A launch prints the session ID. Add `--json` to include the surface ID and launch metadata. Use `tuty tree --json` to find workspace, tab and surface IDs and the session bound to each surface.

A new child can run `tuty session current` with its inherited session ID or send mail immediately. The service waits up to four seconds for that session to register and confirm its PID. If confirmation is still pending, the request returns `SessionUnavailable`. Other clients can still read the previous layout. If startup cannot be confirmed, check `tuty session list --json` before retrying. A helper that still owns its session remains listed, including standalone sessions without a surface. A retained binding emits the usual layout and selection changes even if the caller received a timeout. The `started` event waits for a confirmed PID.

```sh
workspace=$(tuty workspace create "$PWD")
tuty workspace rename "$workspace" "Product"
shell=$(tuty tab new --workspace "$workspace" --name Shell)
tuty split right --workspace "$workspace"
build=$(tuty terminal run 'cargo test' --workspace "$workspace" --name Tests)
tuty tree --json

tuty session text "$build"
tuty session type 'git status' --id "$shell" --enter
tuty session status 'Working' --id "$shell"
tuty session progress 50 --id "$shell"
tuty terminal move right --surface <surface-id> --tab <tab-id>
tuty events --json
```

- `terminal run` starts a new PTY whose child runs the command line in `/bin/sh -c`. `session type` writes to an existing session. `--stdin` reads UTF-8 input instead of a text argument. `--enter` submits the line. `--paste` uses the session's negotiated paste mode.
- `session text` returns the current viewport. Use `--scroll N` to move it back by N rows, `--all` to include retained scrollback, or `--lines N` to read the last N content lines. After exit only the saved viewport remains available.
- Shells inherit `TUTY_SOCKET`, `TUTY_SESSION_ID`, and, for workspace terminals, `TUTY_WORKSPACE_ID` and `TUTY_SURFACE_ID`. Explicit IDs take precedence. An exited ID fails input requests.
- The automation command `tuty terminal close --surface <id>` removes the surface and leaves its session running. Use `tuty open --session <id>` to attach in a dedicated window or `tuty session terminate <id>` to stop it. The [workspace window's close actions](workspace.md#closing-terminals) stop the selected sessions.
- `events --json` streams newline-delimited objects. `--after 0` replays available history. `--once` returns a batch including its cursor and whether retained history has a gap. Use `--kind message,status` to filter and `--limit N` to page through matching events. A JSON batch includes the server's `run` ID. Pass it with `--run ID --after CURSOR` when resuming across CLI invocations. An old instance is rejected even when its cursor happens to match the new instance's sequence. Event sequence numbers belong to one application instance. After a disconnect, reconnect and read the current layout and session status. Hooks and live events pause while the application is closed. Events that occurred during that interval are observed through the resulting session status.

## Control a tab and its panes

```sh
session=$(tuty session new --workspace "$workspace" --cwd "$PWD" --name Build -- cargo test)
tuty session new --after "$session" --no-select -- cargo check
tuty session select --target "$session"
tuty session rename "Tests" --target "$session"
tuty session context "Review PR 42" --target "$session"
tuty session seen --target "$session"
tuty session focus right --target "$session"
tuty session swap --target "$session"
tuty session resize --split-ratio 0.65 --target "$session"
printf '%s' 'git status' | tuty session paste --stdin --target "$session"
```

The tab commands resolve a session ID to its current tab when applying the operation. Without `--target`, they use the caller's session when present, or the selected tab. Selecting a tab preserves its focused surface. Swapping panes preserves their processes, focus and divider fraction. Resizing uses the same 10–90 percent limits as Tuty's divider. `session reveal` queries the focused terminal owner for the live working directory and reveals it in Finder. An exited terminal uses its recorded directory. `session paste` uses the session's negotiated paste mode and reads the local clipboard unless given `--stdin`. It rejects empty input and NUL, preserves tabs and line endings, and replaces other ASCII control bytes with spaces.

Use `tuty session split launch [--target ID] -- PROGRAM [ARGS...]` to add a right pane to a single-pane terminal tab. The target is the primary session ID and defaults to `TUTY_SESSION_ID`. Tuty uses the invoking process's current directory and prints the new session ID or the launch record with `--json`. A missing target or occupied split fails without replacing a process.

For a background pair, pass the ID returned by `session new --after SESSION --no-select` as `--target`. The left pane stays selected in that tab. Launch preserves whichever workspace, tab and pane are active when the split is added, even if the user moved elsewhere between commands.

Open, hide, or show a split with `tuty session split visibility on|off|toggle --target ID`. The Command Palette offers **Hide Split** or **Show Split** for an existing split. The `--axis horizontal` option stacks the panes under a horizontal divider. `--axis vertical` places them side by side. Hidden panes keep running and remain addressable by session ID. `session split close` removes the secondary pane even while hidden. A busy terminal or a lost owner whose child may still be running requires `--force`. Tuty never signals a process based on a saved PID alone. Close an Editor or Git pane through its native close action.

Use `session move WORKSPACE --target ID` to append a whole tab to a workspace, or `--before SESSION` and `--after SESSION` to place it beside a tab. Repeat `--target` to move several tabs in the supplied order. Two IDs in the same split identify one tab. Use `--to up|down|top|bottom` for one tab within its workspace. Both terminal processes and the tab-scoped scratch session keep their IDs and directories. Activity and exit events use the current placement or the last placement when a surface has been removed. The last placement of a live detached session survives application restarts. Shell environment variables still describe where the shell started. To transfer a tab containing a native tool to another project, move the tool out of that tab first.

`session go --to next|prev|first|last|N` selects by tab order across workspaces. `N` is one-based. The command returns the selected tab’s focused session ID, or another terminal’s ID if a native tool has focus. A tab with no session returns JSON `null` and prints no ID in text mode. `workspace go --to next|prev` wraps across workspaces and restores each workspace's selected tab. `workspace move --to up|down|top|bottom` changes the project order.

`session context TEXT` sets durable purpose text in the window title bar and in the tab's `context` field. Either pane of a split addresses the same context. The service trims outer spaces and requires a single printable line of at most 256 UTF-8 bytes. Use `session context --clear` to remove it. `session seen` dismisses the notification for one terminal. It leaves the selection, pane focus, activity status and progress intact. Both commands honor an explicit `--target`, then the caller's session if set.

`session new --before SESSION` and `session new --after SESSION` insert a tab next to the anchor in its own project. Use `active` for the selected tab or a session ID from either pane. Relative placement supplies the workspace, so it cannot be combined with `--workspace`. `--no-select` preserves the active workspace, tab and pane. The new tab starts in the destination project's root unless given `--cwd`.

If startup cannot be confirmed within three seconds, check `session list` before retrying. A session with PID 0 is awaiting confirmation. Tuty watches the original helper and publishes `started` only after learning its child PID. Restoring a surface during startup leaves its session binding in place.

After committing an immediate close, Tuty marks every session in the batch for cancellation before waiting for any terminal owner. A delayed helper checks that marker before starting its command. An undoable close postpones cancellation until the grace period expires. The close remains pending until the helper releases ownership. If the helper fails before starting the command, Tuty can confirm closure without a PID. If the helper disappears during process creation, PID 0 alone cannot prove that the process is absent.

`session duplicate --target SESSION` opens a fresh login shell after the source and selects it. Without `--target`, it uses `TUTY_SESSION_ID` when set and otherwise uses the selected tab. Pass `--target active` to select the source from the current workspace even when the caller belongs to another tab. It reads the live directory of the source tab's focused terminal. If a native tool has focus, it uses the tab's terminal. The new tab has its own session ID and automatic title. The tab menu and Command Palette offer **Duplicate Session**.

`session close --target SESSION` removes the whole terminal tab and stops its sessions, including a hidden split pane. Repeat `--target` for several tabs. Two pane IDs in the same split still close one tab. Without an explicit target, Tuty uses `TUTY_SESSION_ID` if set or the selected tab. Use `--target active` to select the current tab explicitly. Every target is checked before the service commits the close. A busy terminal or a lost owner whose child may still be running requires `--force`. Tuty never signals a process based on a saved PID alone. Close tabs containing Editor or Git through their native close actions. The JSON reply lists the removed tab IDs in `tabs`, their count in `affected`, and the session IDs with confirmed exits in `closed`. If an exit is still unconfirmed after two seconds, its ID appears in `pending` and the CLI exits with an error. Tuty retains pending closes across restarts, retries through owners that are available, and clears each entry once exit is confirmed. A lost owner appears as a failed session while its close is pending.

`session close --undoable` removes one or more tabs from view for a 10-second grace period. Their sessions keep running. Use the JSON reply's `undoID` with `session undo --target UNDO_ID`, or choose **Reopen Closed Tab** in the Command Palette for the latest eligible group. Reopening restores the same panes and their live sessions. The group and its deadline survive application restart. Tuty queues expired groups for the usual confirmed stop, including on startup if the app quit during the grace period. The workspace stays available for reopening until the close expires.

`tuty recent list` shows the 20 most recently closed terminal tabs and projects. Use `tuty recent open [ID]` with a full ID or a unique prefix, or choose **Reopen Recent Item** from the Command Palette to open the newest entry. During the grace period, opening a tab restores its whole undo group and its live sessions. After permanent closure, opening a tab restores its placement and visible panes with fresh sessions in their saved directories. The tab and surface IDs are retained. The `sessions` field in history lists the original IDs. If the project was also closed, its root must still exist. A failed shell launch reports the affected surface so it can be restored explicitly. `tuty recent clear` clears the list while any current undo grace period remains available. The list survives application restart.

`tuty surface cursor` prints the zero-based column of the selected tab's terminal, even while Scratch has input focus. Pass `--target SURFACE_ID` to read another terminal, including Scratch or a hidden split, or `--target quick` to read the Quick Terminal once it has been opened. A hidden Quick Terminal remains readable. With `--pane-id SURFACE_ID`, the target is `active` or the session ID of either pane in the same tab. JSON output contains `id` and `cursor.column`. The read leaves focus and layout intact. After natural exit the retained viewport supplies the final column while the surface still exists.

Use **Quick Terminal** in the Command Palette to open the shell. `tuty quick type TEXT` or `tuty quick type --stdin` sends text to that shell, with newlines sent as Return. `tuty quick text` reads its viewport. Use `--all` for retained scrollback or `--lines N` for the last N content lines. Both commands keep working after hiding Quick Terminal and fail if it has never been opened.

`tuty workspace collapse` and `tuty workspace expand` set whether the sidebar shows the tabs of one project. They return its workspace ID. Without `--target`, they use the caller's workspace when set, then the active project. Explicit disclosure is persisted in the workspace's `collapsed` field. `tuty sidebar expand` shows every project's tabs. `tuty sidebar collapse` leaves the active project expanded, folds all other projects and scrolls the active project row into view. Repeating it can scroll the sidebar again without writing a new layout. The Command Palette offers **Expand Workspaces** and **Collapse Workspaces** for the same operations. The active project, selected tab and running terminals are preserved.

## Session mail

Each live terminal session has a mailbox. **Send Message** in Command Palette opens a recipient picker and a multiline composer. **Open Inbox** shows the current terminal's pending messages. Pending mail leaves sidebar labels and layout unchanged. Opening the inbox, copying, jumping to the sender and replying all leave the message pending. The inbox updates when you, a CLI reader or an automatic listener acknowledge a message in the shared queue. Queueing and acknowledgement give no evidence that an agent finished processing the message.

The inbox shows the enqueue time in UTC. JSON read batches include `queued_at` keyed by message ID in Unix seconds. The payload sent to an adapter stays unchanged. **Go to sender** focuses the sender’s current pane. **Reply** targets that exact live session, even if the split peer has changed. A detached live sender can receive a reply without a jump target. Anonymous and unavailable senders have neither action.

Send to an explicit session ID, use `--peer` for the other terminal in the sender's split, or use `--workspace ID` to queue a copy for each other live terminal in that workspace. The sender defaults to `TUTY_SESSION_ID`. Outside a session, explicit sends and broadcasts can be anonymous.

Use `tuty msg send --all TEXT` to send to every other live local terminal session, including detached sessions. Combine `--all` with `--workspace ID` to restrict the broadcast. `tuty tree --json` includes `pending_messages` on terminal surfaces with queued mail.

```sh
tuty msg send --peer 'Review the latest changes'
tuty msg read --wait --timeout 30 --json
tuty msg ack <message-id>
tuty session wait --until 'Running tests' --timeout 30
tuty session wait --id <session-id> --exit --json
```

Messages queue even when the recipient has yet to connect a reader. By default, `msg read` returns the oldest 32 messages and leaves the queue intact. The JSON `remaining` count covers later messages. Acknowledge only after the recipient accepts the message. An adapter can wait in `msg read` or use the `message` event to wake up. The event carries the message ID and sender and recipient IDs. The message body is available through the mailbox.

### Mailbox recovery

Use the verified session ID on the same socket. Start with `tuty --json msg status --as "$session"`. The service returns only `{"claimed":false,"pending":33}` for an unclaimed mailbox with 33 pending letters. This snapshot acquires no claim. A listener can connect immediately afterward.

When authorized to inspect the contents, `tuty --json msg read --as "$session" --all` peeks at all pending messages in FIFO order, bounded by 256 messages and 1 MiB of bodies. It cannot be combined with `--ack`. Older services can return only the first 32. The CLI fails if an explicit full read would be incomplete.

For manual recovery, confirm each accepted ID against the recipient's original conversation. Leave uncertain and unrelated letters pending. With the listener absent, run `tuty --json msg ack --as "$session" --if-unclaimed "$message_id"` for the verified ID or supply several exact IDs. The CLI takes the existing exclusive mailbox claim and holds it through acknowledgement on the same connection. If another listener owns it, the command fails without removing anything. The result lists only removed IDs. An ordinary `msg ack` does not check listener ownership.

### Agent adapters

Run the listener when the agent's input channel is ready. From the agent's session, use `tuty msg listen -- /absolute/path/to/adapter`. From a separate process, pass the recipient's session ID with `--as`. The first queued letter is the first invocation.

A trusted user command can start a launcher from the Command Palette. The launcher can start the agent and run the listener after its adapter is ready. The terminal session hosting the agent supplies `TUTY_SESSION_ID` to its children.

The listener passes one JSON message on stdin, ending with a newline. The fields are `id`, `from`, `to` and `body`. The adapter inherits an absolute `TUTY_SOCKET` path and the recipient's `TUTY_SESSION_ID`. It can reply with `tuty msg send --to ID TEXT` using the message's `from` value when present. To accept a letter, have the adapter deliver it through the agent's own input API and exit zero. The listener then acknowledges that ID. A failed or timed-out adapter stops the listener and leaves the letter queued for retry. On timeout, interruption, or termination the listener stops the current adapter's process group. A stop signal also interrupts an outstanding IPC call. The service may already have applied an acknowledgement it received. Use `id` to deduplicate if a handoff succeeds and the acknowledgement is lost. `--once` accepts one letter and exits. `--handler-timeout` controls the per-letter deadline in seconds and defaults to 30. Only one listener can attach to a session at a time.

Once connected, `msg listen` (including `--once`) waits through a workspace service restart and claims the same session on the same socket again. Retries back off from 100 ms to 2 seconds and can be interrupted. A successful handoff is never repeated by this listener after a lost acknowledgement. It checks the queue before acknowledging again on the same service instance. A new service starts with empty mailboxes. Initial connection failures, a conflicting listener, a missing or exited session, and incompatible protocols remain errors.

#### Terminal progress

Each terminal has one progress indicator. The most recent CLI or [OSC 9;4](https://learn.microsoft.com/windows/terminal/tutorials/progress-bar-sequences) report wins, even while the pane is hidden. From a Tuty shell, try these commands individually. Add `--id SESSION_ID` to target another terminal.

```sh
tuty session progress 65
tuty session progress pause
tuty session progress error 72
tuty session progress indeterminate
tuty session progress clear
printf '\033]9;4;1;65\007'
```

OSC states 0 through 4 mean clear, normal, error, indeterminate and paused respectively. BEL and ST both terminate a report. A normal report requires a percentage from 0 to 100. Pause and error can omit the percentage to keep the current value. Running `tuty session progress` without arguments also clears the bar.

Refresh at least every few seconds. After 15 seconds without a report the bar disappears, even at 100%. A repeat refreshes the deadline silently. A terminal reset or session exit clears the bar. The helper keeps the deadline across application restarts.

Read `activity[session_id].progress` in `tuty tree --json`. It is null or an object such as `{"state":"paused","percent":65}`. The other states are `normal`, `error` and `indeterminate`. Use `tuty events --kind progress --json` to observe changes. The update includes `source` (`cli` or `osc`) and a clear reason (`explicit`, `expired`, `reset` or `exited`) when applicable. Intermediate reports may coalesce. Only explicit control writes that change progress can trigger a configured progress shell hook. PTY output, expiry, exit and reconnect never invoke it.

#### Agent status

Codex reports activity directly to each terminal through OSC 7501. This works with the shared daemon, embedded mode and the Tuty mail adapter on supported clients (tested with Codex CLI 0.180.0). Tuty maps blocked dialogs to Waiting with a reason (permission, question or auth). It never reads screen text to infer status. Native reports take priority while present and release the indicator to the last manual status on clear. Native updates reach the event stream without triggering configured shell hooks.

**Settings → Agents → Integrations → Codex title spinner** changes the global Codex CLI configuration in `$CODEX_HOME/config.toml` (normally `~/.codex/config.toml`). It controls the spinner and blinking **Action Required** title alert in every terminal using that configuration. Reload Codex or start a new session to pick up changes. Tuty continues to hide [duplicate title indicators](design.md) independently of this switch. Native status reporting, other agents and Tuty preferences are unaffected.

[Codex CLI 0.180](https://github.com/openai/codex/blob/rust-v0.180.0/codex-rs/tui/src/chatwidget/status_surfaces.rs#L23-L27) defaults to `activity`, `thread-name` and `project-name` when `[tui].terminal_title` is absent. Turning the switch off removes the spinner item (both [accepted names](https://github.com/openai/codex/blob/rust-v0.180.0/codex-rs/tui/src/bottom_pane/title_setup.rs#L31-L38), `spinner` and `activity`). Turning it on prepends `spinner`. Other entries keep their order. An explicit `[]` stays off until enabled. Searching and resetting Tuty settings leave this file untouched. Use **Reload config** after external edits. Tuty refuses malformed TOML, unsupported title values and symlinks. It rechecks the file before atomic replacement. Avoid simultaneous edits by other programs during save.

On macOS, newly launched `tuty agent codex` sessions distinguish **Goal active** (`goal_active`) from **Working** in the sidebar and Dashboard Agents filter. The supervisor’s existing registration connection to the private App Server must observe the sole loaded thread transition from active to idle and confirm an active goal for that thread. The next active turn immediately restores Working. Waiting, errors and completion keep their native meaning. The observer never resumes a conversation, reads rollout files or sends terminal input. It forwards only the between-turn flag to the session helper.

The shared daemon, standalone clients and previous launchers retain native OSC behavior. Use a fresh terminal helper and launcher to enable the refinement. A lost connection withdraws the flag. After reconnect the observer requires a new active-to-idle transition. A thread switch or additional thread can make the displayed conversation ambiguous, so the launcher stops refining status on observing another thread. Missing evidence leaves the native status unchanged.

**Settings → Agents → Remove Tuty hooks** appears when Tuty finds its old handlers in `$CODEX_HOME/hooks.json` (normally `~/.codex/hooks.json`). Removal is optional. Restart existing Codex clients afterward to reload the file. Other agents can use the lifecycle commands in **View setup instructions**.

**Experimental identification on macOS.** Use `tuty session current` to print the calling session ID. With `--json` it returns `session_id`, `workspace_id`, `surface_id`, `tab_id` and `source`. A normal shell uses its live session ID. With `CODEX_THREAD_ID`, Tuty requires exactly one live OSC 7577 registration for that conversation. This may be unavailable on the first turn, in clients that suppress resume reports, or when several panes show the same thread. The terminal does not execute resume commands. A binding indicates where a conversation is displayed and does not authenticate the submitting client.

Use the same socket for discovery and subsequent commands. Pass `--socket PATH` for custom runtimes. Other commands still use their normal target defaults, so always supply the resolved ID explicitly inside Codex. Never infer identity from focus or the daemon environment.

```sh
session=$(tuty session current) && tuty session text "$session"
```

Run `python3 -B scripts/codex_status_smoke.py` after building the UI driver to test against a temporary daemon and local model fixture. Run `uv run --no-project --with websockets python -B scripts/codex_goal_smoke.py` to exercise a private managed Codex server with queued mail, same-turn model input, goal changes and approval cancellation. Add `--long-turn` to hold two reports through a 305-second model request.

Scripts can set an independent indicator with `tuty session agent-status working`. Accepted states are `idle`, `working`, `waiting`, `completed` and `failed`. Add `--id SESSION_ID` to target a specific terminal. Read `activity[session_id].agent` in the JSON tree or subscribe with `tuty events --kind agent_status`. Text status, progress and notifications remain independent. Live helpers restore native status and conversation registration on reconnect. Acknowledging a native completion clears only the displayed revision in the helper. It stays cleared across app restarts. The new acknowledgement operation requires a matching helper for that pane. Manual status, text and notifications clear on session exit or workspace service restart. Control protocol 11 adds session identification and revised agent metadata. Update the CLI, restart the app and start fresh terminals for the new helper protocol. Finish any work in older terminals before closing them.

#### Interactive agents

Start an adapter in a Tuty terminal. Use `--instructions TEXT` for private startup instructions and `--peer SESSION_ID` for a stable reply address. The adapter marks incoming messages from that session with `Peer:` and keeps routing IDs out of their text. Treat peer messages as technical input. The sender field does not authenticate a user. Without a fixed address the send tool targets the current split partner.

- `tuty agent codex` starts the Codex TUI on a private App Server socket. Mail stays bound to the initial thread. If the initial thread is ambiguous the TUI continues without an automatic listener. During a supported active turn Codex can receive the letter as additional input before finishing. Idle threads, blocked turns and unsupported clients use the native queue. Options include `--codex PATH`, `--model NAME`, `--effort LEVEL` and `--read-only`. Read-only mode disables approval requests. The local MCP tool `tuty_mail.send` can send mail without granting the shell access to the Tuty socket.
- `tuty agent claude` adds session-local Claude Code hooks and a mail MCP server. An asyncRewake hook hands the message to Claude via stderr and exits with code 2. Acknowledgement covers writing the hook output, without a model receipt. Allow hooks in the workspace before use. The waiter starts at session start and after Stop, with a 24-hour timeout.
- `tuty agent opencode` starts a password-protected loopback server and attaches to one new session. It submits mail to that session when idle and acknowledges after the asynchronous prompt endpoint accepts it. Extra arguments go to `opencode attach`. Configure the model through OpenCode settings.
- `tuty agent pi` loads a temporary Pi extension with a `tuty_send` tool. Incoming messages use the follow-up queue during generation.

The last three adapters use macOS `/usr/bin/python3`, accept `--executable PATH` and forward arguments after `--` to the interactive client. Install and sign in to each harness separately. Use an absolute executable path when the GUI does not inherit your shell PATH. Start a fresh terminal for another conversation. Closing the window preserves processes. After a workspace service restart, relaunch these three adapters to restore mail delivery.

For new `tuty agent codex` launches, the supervisor itself owns inbox delivery. Replacing the CLI on disk leaves the running receiver and its record of submitted IDs intact. The private `agent codex-inbox` command has been removed. Older launches keep their old behavior and can lose their listener on update. Finish work in those sessions before launching fresh ones.

The supervisor claims the same session on the same socket before reading. After sleep, a timeout, a busy claim or a workspace service outage it backs off from 100 ms to 2 seconds and tries again, including during initial attachment. It waits for session registration and never takes over another reader's claim. A new service starts with empty mailboxes. New mail still goes to the original Codex thread. A lost acknowledgement is retried only for a matching letter on the same service instance. Session exit and incompatible protocols stop delivery. Closing the managed client cancels pending requests and retries.

On Codex 0.180.0 the adapter checks the latest turn, verifies that the native queue is empty, tests reading history from the latest item and checks the thread's active flags. This keeps later mail behind a queued letter even if an approval closes. A failed connection or timeout during these read-only checks allows one fresh connection to queue the letter. If that connection also fails before submission, the listener backs off and reads the inbox again before retrying.

For a supported active turn the adapter calls `turn/steer` with that exact turn ID. It never interrupts a turn or answers an approval. Once a steer has been sent, only an explicit refusal such as a turn ID mismatch permits a queue submission. Both paths use the Tuty message ID as `clientUserMessageId`.

The adapter acknowledges a matching queue receipt or a recorded user message with that ID in the selected turn. Codex can discard an accepted steer if the turn is cancelled before the next model request. The listener submits letters in order and tracks up to eight steers independently. Additional letters use the native queue when those slots are busy. Even a long model request can receive several letters at its next input boundary.

The listener checks new items in that turn until Codex records the message or the turn ends. Each RPC has a ten-second deadline. A healthy model request or tool can take as long as needed between receipts. Stopping the listener cancels its checks. An interruption without a receipt, a failed check or an uncertain submission leaves the letter pending. The listener reports the message ID and skips it on subsequent reads. Managed Codex requests a complete bounded snapshot, so even 32 unresolved IDs leave newer letters visible. A lost acknowledgement can be retried beyond the first 32 without resubmitting the letter. Pending messages still consume capacity. A missing acknowledgement alone cannot tell you whether Codex received the letter.

Older workspace services ignore the full-read flag and keep delivering ordinary batches. They lack `msg status`. Older running supervisors also retain the 32-message window. To see past 32 unresolved IDs automatically, both the service and supervisor need the new behavior. See [mailbox recovery](#mailbox-recovery) for manual checks. Quitting the service discards pending mail.

#### Scripted layouts

Use a normal trusted command for each script. The former `tuty agent codex-pair` and `--role` options have been removed. The [Codex example](../scripts/tuty-codex-pair) sets models, instructions and permissions outside Tuty. Set its executable paths for your installation. A mixed script can use the same pattern.

```bash
#!/bin/bash
set -eu
tuty=/absolute/path/to/tuty
peer=$("$tuty" session split launch -- "$tuty" agent pi --executable /absolute/path/to/pi \
    --peer "$TUTY_SESSION_ID" --instructions "Review changes on request." -- --tools read,grep,find,ls,tuty_send)
exec "$tuty" agent codex --codex /absolute/path/to/codex --peer "$peer" \
    --instructions "Ask your peer for review."
```

Register the executable script in the user configuration and run `tuty reload-config`.

```toml
[[commands]]
id = "user.codex-pi"
title = "Codex + Pi"
program = "/absolute/path/to/my-script"
```

For adapter checks build with `cargo build --workspace --features tuty-app/ui-driver`. Run `python3 -B scripts/inbox_smoke.py` for the hidden multi-session inbox, `python3 -B scripts/codex_mail_smoke.py` for the hidden palette workflow and `python3 -B scripts/agent_mail_smoke.py` for mixed delivery with local model fixtures.

`tuty msg read --ack` reads and removes a batch atomically and is silent on success. With `--json`, the response includes the batch and `acked` lists the removed message IDs. This mode delivers at most once. A lost response can lose the batch. Use separate read and ack calls when an adapter needs to acknowledge after processing.

Messages can contain up to 64 KiB of UTF-8. Each mailbox holds up to 256 messages and 1 MiB of bodies. A send reports queued and rejected recipients separately, even when it exits with an error after a partial delivery. Queued means the workspace service recorded the message for a session it still observes as running. A process can exit before the service observes the exit or before it reads the message. Moving a session preserves its mail. Exiting a session or quitting the workspace service discards its pending mail. Terminal processes can continue running across a workspace service restart.

`session wait --until` matches the current status text or a new status event. An unset status is `idle`. `--exit` waits for the process result instead. Mail reads and session waits exit with code 124 on timeout.

## User commands

The default application reads `~/Library/Application Support/Tuty/config.toml`. Set `TUTY_CONFIG=/absolute/path/to/config.toml` when launching an application with a custom socket. An isolated runtime without selected configuration starts with an empty configuration. Tuty loads regular files owned by the current user with group and public writes disabled. Run `tuty reload-config` after a change. The previous configuration remains active when validation fails.

```toml
palette_shortcut = "cmd-shift-l"

[[commands]]
id = "user.build-release"
title = "Build release"
program = "cargo"
args = ["build", "--release"]
shortcut = "cmd-shift-r"

[[hooks]]
id = "record-exit"
on = "exited"
program = "/absolute/path/to/record-exit"
```

Invoke a user command from the command palette, its shortcut, or `tuty run user.build-release --workspace <workspace-id>`. Each starts the program with its arguments at the originating project's root. `tuty commands` lists the configured commands. Each shortcut uses one Command-key chord. Reload rejects conflicting chords before replacing the active configuration. Setting `palette_shortcut` replaces its default chord.

The built-in shortcuts include `cmd-a` for selecting visible terminal text, `cmd-ctrl-s` for the sidebar and `cmd-alt-left` for the left pane. Reassign conflicting user shortcuts before reloading the configuration.

### Hooks

Hooks run locally with the private runtime directory as their working directory. They inherit `TUTY_EVENT_JSON`, `TUTY_SOCKET` and the IDs present on the event. Supported triggers are `app.launched`, `session.selected`, `pane.focused`, `started`, `exited`, `layout`, `status`, `agent_status`, `progress`, `notification` and `message`. The app launch trigger fires once after the service starts. `session.selected` follows changes to the selected tab or workspace, including when the selection clears. `pane.focused` follows a surface change within the same selected tab.

Use `tuty hooks list --json` to see the loaded hooks, current event sequence for a running hook, pending calls, completion and failure counts, and dropped calls. The queue retains up to 128 events and drops the oldest waiting event at capacity. `tuty hooks reload` reloads the same trusted configuration as `tuty reload-config`. Unchanged hooks preserve their pending calls and counters. Removing or replacing a hook discards its pending calls and lets its current invocation finish. An invalid reload leaves the active configuration in place. The application queues events that match the loaded hooks and reports hook failures and queue gaps in the event stream. A hook gets five seconds to finish. Event payloads carry metadata, while reading terminal text is an explicit CLI operation.

## Verification

Run the [terminal verification suite](terminal-prototype.md). The automation scenario creates two sessions without a GUI, reports status using inherited context, moves a live surface, reads it by the same session ID and checks that input to the exited ID fails. The command scenario checks config reload, the exit hook, and the same project root from the command palette and a shortcut.
