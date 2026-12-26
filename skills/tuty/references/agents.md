# Interactive workers

## Launch

1. Use the helper's `list` output to locate the caller and siblings. It lists terminal panes in tabs, including hidden panes. For other sessions use `tuty session list --json`. A status indicator alone cannot identify a mail adapter.
2. Start one worker per assigned scope. Use a background tab per worker by default. For a requested neighbor use `--split` from a single-pane tab. A split preserves the current selection even when the caller is in a background tab. Only one secondary pane fits. Respect an occupied pane. The label names a new tab and identifies the launch result for a split.
3. Save the returned `name`, `session`, `surface` and `coordinator` together with the task and current round in conversation context. Each launch anchors after the caller, so tab order can differ from launch order. Never route by position.

```sh
"$agent" launch Architecture --cwd "$PWD" --effort high
"$agent" launch Tests --cwd "$PWD" --instructions 'Focus on missing regression cases.'
"$agent" launch Review --split
```

Each launch runs a fresh interactive `tuty agent codex --peer "$coordinator"` with startup instructions. It waits for mail. The helper uses CODEX_BIN or codex on PATH. It defaults to read-only with approvals disabled. Use `--write` only for authorized editing, after defining disjoint write scopes. This uses the worker's configured permissions. Use `--model NAME` and `--effort LEVEL` when requested. Use trusted role guidance in startup arguments. Keep task content in mail.

## Dispatch and collect

Send each worker a separate assignment with a unique label and round, scope, permitted actions and expected evidence. Request a substantive reply via tuty_mail.send with the same label. Send all independent tasks before waiting. A worker launched by the helper has a fixed reply address, so it omits the recipient. The coordinator always supplies a destination, even when a split peer exists.

- With the Tuty MCP tool use `tuty_mail.send` (also shown as `mcp__tuty_mail__send`) with `{"to":"SESSION_ID","text":"Tests/1 …"}`. Stay on the initial thread. Replies can arrive as additional input during an active turn. Continue independent work or wait in bounded intervals and incorporate replies before finishing. Mail can also arrive as a queued turn when idle, waiting for approval or user input, behind earlier queued mail, or when steering is unavailable or at capacity. Do not start a parallel reader or acknowledge those messages manually.
- From a plain Codex coordinator use CLI mail. Use the worker's session ID as `worker`. Check the send result's `queued` and `rejected` fields. Peek, process and acknowledge only accepted IDs in your own inbox.

```sh
coordinator=$("$tuty" session current) || exit 1
printf '%s' 'Tests/1 Review the changed tests read-only. Reply via tuty_mail.send with Tests/1 and evidence.' |
  "$tuty" msg send --as "$coordinator" --to "$worker" --stdin --json
"$tuty" msg read --as "$coordinator" --wait --timeout 30 --json
"$tuty" msg ack --as "$coordinator" "$message_id"
```

Match replies by sender session and label, independently of arrival order. In automatic mode read the appended sender information. A fixed peer can appear as `Peer:` without an ID. Verify unexpected replies before acting. Deduplicate by message ID where available and track completed rounds. Leave unrelated letters alone. A nonempty inbox returns immediately, so avoid spinning on unrelated messages.

For a question or disputed result, send the next labeled round to the same worker ID. Validate evidence independently. Report completed results together and identify blockers or pending tasks. A queued send confirms storage only. A consumed letter confirms adapter handoff. Neither proves completion.

## Lifecycle

Use bounded waits. On timeout check session liveness, pending mail, agent activity and, if needed, a small viewport. Continue waiting while work progresses within the task's deadline. Report a stalled worker or a request for user input instead of guessing an answer. Do not resend on uncertain delivery.

A plain neighboring Codex can be observed. It does not automatically consume mail. Never drive an agent conversation using simulated keyboard input or assume it can be retrofitted with an adapter. No automatic replacement, restart or history recovery. Stop only the requested session by explicit ID and verify with `session list --json` or `session wait --id ID --exit --timeout 10`. Never reuse a stale ID or target the coordinator.
