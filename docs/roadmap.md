# Roadmap

Stages 1–3 define the daily-use terminal milestone. The verification suite exercises persistent sessions, workspace navigation and headless automation on macOS. Stages 4–7 cover the remaining v1 work.

## 0. Technical prototypes

- Render terminal cells in GPUI from alacritty_terminal. Exercise sustained output, interactive typing, scrolling, Unicode, wide glyphs, selection, clipboard and IME.
- Run PTY and emulator in a separate process. Measure input-to-display latency, frame times, IPC traffic, CPU and memory with one session and dozens of background sessions. Compare snapshots and incremental updates. Disconnect and throttle clients while output continues.
- Reattach to a shell, vim and htop. Check cursor, colors, alternate screen, resize behavior and available history. Kill the GUI and separately simulate server loss.
- Build a native editor candidate with the same GPUI revision. Test large files, Unicode editing and LSP integration. Document missing host responsibilities.

Record hardware, OS, dependency revisions, workloads, measurements and reproduction steps. Choose compatible dependencies, editor component and screen transport using those results. Record unresolved blockers before committing to the production design.

## Delivery sequence

| Stage | Deliverable | Exit check |
| --- | --- | --- |
| 1 | [Terminal core](architecture.md) | Start a build, kill and reopen the GUI, verify the same process and current screen. Explicit termination ends the session |
| 2 | [Workspaces](workspace.md) | Use two projects, resize splits, move a terminal through all placements and restore layout and focus. Reboot restores directories without claiming old processes survived |
| 3 | [Automation](automation.md) | Script a layout and launch commands while the application runs with its windows closed. Observe hooks, statuses and events. Move a session and address it by its original ID |
| 4 | [Native extensions](extensions.md) | Register a test crate and move its surface between a tab, both panes and fullscreen without state loss. Check close cancellation |
| 5 | Editor | Navigate Rust and Go projects, search, inspect diagnostics, hover, jump to definitions and save edits after moving the view |
| 6 | Git | Review changes and history, open a changed line, switch branches, stage, unstage and commit. Exercise fetch, pull and push against a disposable local remote |
| 7 | Stabilization | Repeat stage 0 workloads, investigate regressions, test crash recovery, configuration and keyboard navigation, then install and launch a packaged macOS build |

Exercise the [Command Palette](architecture.md#command-palette) in stages 2–4.

- **2** — Find built-ins and switch between identically named tabs in different workspaces. Cancel a palette search and verify focus returns without terminal input.
- **3** — Define a user command, run it from the palette and its shortcut, and verify both use the same project root.
- **4** — Register an extension action and verify the host checks its availability before dispatch.

Introduce surface identity in stage 2 and refine the internal extension interface in stage 4. **Stage 3 is the first daily-use milestone.** Stage 7 completes the v1 target.

## Later exploration

Consider an independent headless workspace host when remote sessions need to run without the app. Reuse the workspace service and terminal helpers.

Revisit Linux, nested splits, Ghostty and independently distributed extensions only after validating the core workflows. Each requires a separate feasibility decision.
