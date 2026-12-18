# Automation

AGTerm is the interaction reference. Scripts should create workspaces, operate terminals and report agent activity with the GUI closed. The [server](architecture.md) owns these operations. It forwards presentation requests to an attached GUI and reports an explicit error if none is available.

## Proposed CLI

These examples illustrate intent. Command syntax and wire formats are provisional.

```sh
tuty workspace create ~/Projects/tuty
tuty tab new
tuty split right
tuty terminal run "cargo test"

tuty tree --json
tuty session list
tuty session text "$TUTY_SESSION_ID"
tuty session type "$TUTY_SESSION_ID" "cargo check"
tuty session status "$TUTY_SESSION_ID" "Running tests"

tuty overlay open editor
tuty overlay open git
tuty overlay toggle
tuty events --json
```

Expose stable workspace, tab, surface and session IDs in the tree. Pass session context to child shells through TUTY_* variables. Use the live tree to resolve current placement after a move. An explicit target takes precedence over inherited context. If a target has exited, fail without sending input to the focused pane.

Provide human-readable output and machine-readable JSON. Keep reading terminal text and sending input separate from running a command. Make failures visible to scripts through exit status and diagnostics.

## User commands

Define named actions in trusted user configuration without rebuilding Tuty. A command can invoke an existing action with preset arguments or launch a user-defined program in a new terminal at the originating workspace root. Only explicit invocation runs a program. Never load executable commands from a project automatically.

Proposed TOML example for the [Command Palette](architecture.md#command-palette):

```toml
[[commands]]
id = "user.build-release"
title = "Build release"
program = "cargo"
args = ["build", "--release"]
```

Pass arguments directly to the program. Report invalid entries and duplicate IDs without replacing existing actions.

## Events and hooks

Stream lifecycle, layout, status, notification and progress events with relevant IDs. Fetch terminal text explicitly rather than broadcasting shell contents in events. Show agent activity in the sidebar without moving focus.

Load shell hooks only from trusted user configuration. A repository must not register commands merely by being opened. Restrict the control socket to the current user because it grants access to terminal contents and input.

## Acceptance scenario

With the GUI closed, create a workspace, start two sessions and capture their IDs. Subscribe to events, run a build and update its session status. Attach the GUI, move that terminal to the overlay and read output by the original ID. Verify a hook receives the exit event and that subsequent input cannot reach another shell.
