# Automation

The running Tuty application owns workspaces, control events and hooks. CLI commands can create a layout and run programs after the last window closes. Overlay presentation requires a connected workspace window. After Command-Q, use `tuty open` to restart the workspace API. Terminal helpers keep running across application exits.

## Script a layout

A launch prints the session ID. Add `--json` to include the surface ID and launch metadata. Use `tuty tree --json` to find workspace, tab and surface IDs and the session bound to each surface.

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
tuty terminal move overlay --surface <surface-id>
tuty overlay show --workspace "$workspace"
tuty events --json
```

- `terminal run` starts a new PTY whose child runs the command line in `/bin/sh -c`. `session type` writes to an existing session. `--enter` submits the line. `--paste` uses the session's negotiated paste mode.
- `session text` returns the current viewport. Use `--scroll N` to move it back by N rows.
- Shells inherit `TUTY_SOCKET`, `TUTY_SESSION_ID`, and, for workspace terminals, `TUTY_WORKSPACE_ID` and `TUTY_SURFACE_ID`. Explicit IDs take precedence. An exited ID fails input requests.
- The automation command `tuty terminal close --surface <id>` removes the surface and leaves its session running. Use `tuty open --session <id>` to attach in a dedicated window or `tuty session terminate <id>` to stop it. The [workspace window's close actions](workspace.md#closing-terminals) stop the selected sessions.
- `events --json` streams newline-delimited objects. `--after 0` replays available history. `--once` returns a batch including its cursor and whether retained history has a gap. Event sequence numbers belong to one application instance. After a disconnect, reconnect and read the current layout and session status. Hooks and live events pause while the application is closed. Events that occurred during that interval are observed through the resulting session status.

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

The built-in shortcuts include `cmd-a` for selecting visible terminal text, `cmd-ctrl-s` for the sidebar and `cmd-alt-left` for the previous tab. Reassign conflicting user shortcuts before reloading the configuration.

### Hooks

Hooks run locally with the private runtime directory as their working directory. They inherit `TUTY_EVENT_JSON`, `TUTY_SOCKET` and the IDs present on the event. Supported triggers are `started`, `exited`, `layout`, `status`, `progress` and `notification`. The application queues events that match the loaded hooks and reports hook failures and queue gaps in the event stream. A hook gets five seconds to finish. Event payloads carry metadata, while reading terminal text is an explicit CLI operation.

## Verification

Run the [terminal verification suite](terminal-prototype.md). The automation scenario creates two sessions without a GUI, reports status using inherited context, moves a live surface, reads it by the same session ID and checks that input to the exited ID fails. The command scenario checks config reload, the exit hook, and the same project root from the command palette and a shortcut.
