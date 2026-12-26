# Diagnostics

- Missing executable — check `"$agent" bin`, TUTY_BIN and CODEX_BIN. The app can have a different PATH from a login shell. Choose the CLI matching the running app.
- Socket denied — request scoped access for the specific CLI action under the current sandbox policy. The mail MCP tool can send without shell socket access. Do not change socket permissions.
- Missing service — closing windows preserves the API. Quitting Tuty stops it. Reopen Tuty if requested and refresh the tree. Processes can survive while pending mail and activity are lost. An old adapter may have lost its listener. Report this before further dispatch.
- Missing worker — inspect `session list --json` and the launch ID. If a launch timed out, check for an existing tab before any retry. An occupied split rejects a second worker.
- No response — check pending_messages on the surface and inspect a bounded viewport for sign-in, trust or approval prompts. Supported Codex clients send waiting status through OSC 7501. Other integrations may omit it. Never auto-approve. Mail read and session wait return 124 on timeout. A queued task can wait for the initial Codex thread. Switching threads does not retarget the listener.
- Failed send — inspect queued and rejected IDs. Do not repeat a partial broadcast. Exit discards pending mail. A new process has a different address.
