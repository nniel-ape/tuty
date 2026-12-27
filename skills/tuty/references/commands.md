# Local CLI

Use the resolved tuty executable followed by a command below. Global options include `--json` and `--socket PATH`. Keep the inherited socket. Use `--help` on a subcommand for conflicts and available values. Uppercase arguments are placeholders. Brackets indicate optional arguments.

## Addressing

- `tree --json` returns the layout. Join `tree.workspaces[].tabs[].left/right` to `surfaces[].id`, then use `surfaces[].session` for terminal operations. Native surfaces can lack a session. Check `split_hidden` and `focus`. The current shell's workspace environment can predate a move.
- `session list --json` includes detached sessions and process status. Match by `id`. A running record with PID zero still awaits confirmation of its child process. The Layout picker waits for a nonzero PID. `open [--session ID]` opens Tuty or attaches a session in a dedicated window.
- Launch JSON for a workspace terminal includes `session.id` and `surface`. A standalone `session create` returns session info directly. Prefer explicit IDs over selected targets.

A GUI Layout can display live terminals from different projects. It has no workspace, tab or session ID of its own. The tree describes original placements. Window focus in a Layout can differ from tree focus. Use explicit session IDs for automation. Explicit tab selection and pane focus take the workspace window out of a Layout, even when the tree already has that selection. Removing a pane from a Layout or closing the Layout leaves its source running. Do not use terminal or tab close to remove a Layout reference.

## Layout

```text
workspace create ROOT [--name NAME]
workspace select ID
workspace rename ID NAME
workspace go --to next|prev
workspace move --target ID --to up|down|top|bottom
workspace collapse|expand --target ID
workspace close ID
sidebar collapse|expand
tab new --workspace ID [--name NAME]
tab select ID --workspace WORKSPACE
tab rename ID NAME
tab resize ID RATIO
split left|right --workspace ID --tab TAB
terminal run COMMAND --workspace ID [--name NAME]
terminal move tab|left|right --surface ID [--tab TAB]
terminal focus --surface ID
terminal close --surface ID
terminal restore --surface ID
surface cursor --target SURFACE|active|quick
surface cursor --target SESSION|active --pane-id SURFACE
```

Sidebar collapse keeps the active project expanded. Tab ratios use thousandths. Terminal move relocates an existing surface. Terminal close detaches it while leaving its process running. Restore can replace an exited or failed binding with a new session ID. For temporary disconnects, [reconnect to the same session](troubleshooting.md). Cursor columns are zero-based. Terminal run executes a shell command at project root. Prefer direct argv for structured arguments.

## Sessions

```text
session create [--cwd DIR] [-- PROGRAM ARG...]
session new [--workspace ID | --before SESSION | --after SESSION] [--cwd DIR] [--name NAME] [--no-select] [-- PROGRAM ARG...]
session duplicate --target ID
session select --target ID
session go --to next|prev|first|last|N
session move --target ID WORKSPACE
session move --target ID --before SESSION
session move --target ID --after SESSION
session move --target ID --to up|down|top|bottom
session focus left|right|other --target ID
session swap --target ID
session split launch --target ID -- PROGRAM ARG...
session split visibility on|off|toggle --target ID [--axis horizontal|vertical]
session split close --target ID [--force]
session rename NAME --target ID
session context TEXT|--clear --target ID
session seen --target ID
session resize --split-ratio 0.5 --target ID
session resize --grow-left DELTA --target ID
session resize --grow-right DELTA --target ID
session reveal --target ID
session close --target ID [--undoable] [--force]
session undo --target UNDO_ID
session terminate ID
recent list
recent open [ID_OR_PREFIX]
recent clear
```

New accepts `--command STRING` as a shell alternative to argv. Duplicate starts a fresh shell. Relative placement uses the anchor's workspace. Move and close operate on whole tabs and accept repeated targets. Split launch uses the invoking directory and requires a single-pane primary terminal. It keeps that pane selected locally without changing the active workspace, tab or pane. Split close removes the secondary pane regardless of which pane identified the tab. A failed owner may leave a running child. Never add `--force` without authorization to close the affected sessions despite that risk. For undoable closes use the returned `undoID` within the grace period. Check `pending` even on close failure. Recent history is separate from undo.

## I/O and activity

```text
session text ID [--scroll N | --lines N | --all]
session type --id ID [--paste] [--enter] TEXT|--stdin
session paste --target ID [--stdin]
quick text [--lines N | --all]
quick type [--enter] TEXT|--stdin
session status --id ID [TEXT]
session notify --id ID [TEXT]
session progress --id ID [PERCENT | pause [PERCENT] | error [PERCENT] | indeterminate | clear]
session seen --target ID
session current [--json]
session agent-status --id ID idle|working|waiting|completed|failed
session wait --id ID --until TEXT --timeout SECONDS
session wait --id ID --exit --timeout SECONDS
```

Each session shares one bar between CLI and OSC 9;4 reports. Refresh before 15 seconds elapse and clear on completion. Use 0–100 or indeterminate for unknown totals. Pause and error retain the current percentage when omitted. Inspect `activity[session_id].progress` or subscribe with `events --kind progress --json`. OSC reports and expiry never launch progress shell hooks.

Text defaults to the viewport. After exit only the saved viewport remains. Paste defaults to clipboard. Quick addresses the Quick Terminal even when hidden. Verify the receiving shell before submitting input. Use mail for agent dialogue. Wait matches text status or process exit. Inspect `activity[session_id].agent.state` when present. Managed Codex can report `goal_active` between turns on macOS. This is an observed state, unavailable as an agent-status argument.

## Mail and adapters

```text
msg send --to ID TEXT|--stdin
msg send --peer TEXT
msg send --workspace ID TEXT
msg send --all [--workspace ID] TEXT
msg status [--as ID]
msg read [--as ID] [--wait --timeout SECONDS] [--ack | --all]
msg ack [--as ID] [--if-unclaimed] MESSAGE_ID...
msg listen [--once] [--handler-timeout SECONDS] -- HANDLER ARG...
agent codex [--codex PATH] [--model NAME] [--effort LEVEL] [--read-only]
agent claude [--executable PATH] [-- ARGS...]
agent opencode [--executable PATH] [-- ARGS...]
agent pi [--executable PATH] [-- ARGS...]
```

All adapters accept `--peer SESSION` and `--instructions TEXT` before any argv separator. Launch them in interactive PTYs. Claude requires trusted hooks, OpenCode delivers when idle, Pi uses a follow-up queue. See [Codex coordination](agents.md).

CLI mail defaults to TUTY_SESSION_ID. Inside Codex supply `--as ID` on send, status, read, ack and listen using your verified session ID. A listener receives one JSON letter on stdin per invocation and acknowledges on success. Use a single consumer. Status reports only `claimed` and `pending`. A peek returns up to 32 letters by default. Use `read --all` only when authorized to inspect the entire mailbox (up to 256 letters and 1 MiB of bodies). It fails on an incomplete snapshot. Atomic `read --ack` removes the first batch before output and risks loss. For [manual recovery](troubleshooting.md), `ack --if-unclaimed` guards exact IDs against a concurrent listener. Use broadcasts only when requested. All includes detached sessions. Bodies are limited to 64 KiB.

## Automation

```text
commands
run ID --workspace WORKSPACE
reload-config
hooks list
hooks reload
events [--once] [--kind message,agent_status] [--limit N] [--run RUN --after CURSOR]
```

Run starts a trusted user command at project root. Hooks reload reads the same trusted configuration. Events stream JSON lines with --json. Use --once for a batch, --after 0 to replay retained history, and save run and cursor together. On a gap or instance change refresh the tree and session list. Message events carry IDs. Read bodies from the mailbox.
