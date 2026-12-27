# Tuty

Tuty is a native, terminal-first workspace for long-running shells, AI agents, code navigation and Git. Start an agent in one pane, follow a build in another and review the diff in a fullscreen Git view. Move the editor beside the agent without losing your edits.

Tuty supports persistent shells, workspaces, tabs, resizable splits, fullscreen tools, CLI automation and a built-in editor on macOS.

This build uses a fresh workspace profile at `~/Library/Application Support/Tuty/local-v2/` and preferences in `settings-v2.toml`. For a custom socket, select a fresh runtime directory.

## Build and run

With full Xcode and its Metal Toolchain installed:

```sh
make install
```

`make install` builds the release app, installs it at `/Applications/Tuty.app` and opens it. You can reopen **Tuty.app** from Finder. On first launch, Tuty opens a shell in your home directory. Use **⌘T** to add a terminal tab, **⌘O** to open a workspace, **⌘D** to split the active tab, **⌃⌘S** to toggle the sidebar and **⇧⌘P** to find commands and tabs across projects.

Use **⌥⌘E** to open the [editor](docs/extensions.md#editor), **⌘P** to find a file or **⇧⌘F** to search project text. Command-click a path such as `src/main.rs:18:4` in a workspace terminal to open that location. Open [Git](docs/extensions.md#git) with **⌥⌘G** to review staged and unstaged changes. Command-click a diff line to jump back into Editor. Invoke the active fullscreen tool again or use its return button to go back to the terminal.

Closing a tab stops its sessions. Tuty asks first if work may be running. Closing the window keeps the application, its CLI, and terminal sessions running. Quit Tuty to stop the workspace API and leave terminal sessions running. See [closing and restoring terminals](docs/workspace.md#closing-terminals).

The app and CLI use `~/Library/Application Support/Tuty/local-v2/control.sock` by default.

```sh
/Applications/Tuty.app/Contents/MacOS/tuty tree --json
/Applications/Tuty.app/Contents/MacOS/tuty session list
/Applications/Tuty.app/Contents/MacOS/tuty open --session <id>
/Applications/Tuty.app/Contents/MacOS/tuty session terminate <id>
```

See [automation](docs/automation.md) for headless workflows and [verification](docs/terminal-prototype.md) for the native and load checks.

## Development

Run `make` from the repository root to list the targets. `make build` builds debug binaries in `target/debug/` with the default Cargo configuration. `make app` builds release binaries and packages them into the macOS app.

Use `make up` to build the release app and restart the GUI for `TUTY_SOCKET` or the default profile. It starts the app if needed. The workspace API briefly disconnects while terminal sessions keep running. Resolve any unsaved editor prompts in Tuty. If you cancel quit, the command times out without forcing the app to close.

Run `make install` again to update the app in Applications. It uses the same socket, settings and config as `make up` and opens the installed bundle after the update. A canceled quit leaves the existing installation in place. The command needs permission to write to `/Applications` and replace the existing bundle. Keep any custom Cargo target directory separate from the installed bundle.

Run `make fmt` to apply formatting or `make verify` to check formatting, compile all workspace targets, run tests and run Clippy with warnings denied. The individual checks are available as `make fmt-check`, `make check`, `make test` and `make lint`.

Run [native verification](docs/terminal-prototype.md) with `make verify-ui`, `make verify-integration` or `make verify-load`. Use `make verify-all` to run `make verify` followed by all three suites with one debug driver build.

### Development build storage

Dev and test builds keep line numbers for workspace backtraces and omit debug information for dependencies. Keep incremental compilation enabled for day-to-day edits. Use `CARGO_INCREMENTAL=0` only for disposable worker builds.

Give each concurrent worktree its own Cargo target and build directories. Reuse a small, stable set of paths across jobs and keep the same profile settings. Changing codegen units or compiler wrappers per job creates additional artifact variants. Run UI checks with the app, CLI and session helper from the same build. Finish those checks before reusing the paths.

When builds and tests are idle, preview workspace cleanup with `cargo clean --profile dev --workspace --dry-run`. Omit `--dry-run` to clear workspace members’ dev artifacts while keeping third-party dependencies and release builds. Cargo may also remove the top-level debug executables, so rebuild before using them again.

## Reading guide

| Document | What it covers |
| --- | --- |
| [Product](docs/product.md) | Daily workflows and release boundaries |
| [Architecture](docs/architecture.md) | Process ownership, stack and reconnection |
| [Workspace](docs/workspace.md) | Tabs, splits, fullscreen tools and focus |
| [Extensions](docs/extensions.md) | Native crates, Editor, Git and future runtimes |
| [Automation](docs/automation.md) | CLI examples, events and hooks |
| [Design](docs/design.md) | Visual language and keyboard interaction |
| [Roadmap](docs/roadmap.md) | Prototypes, delivery order and acceptance checks |

**Decision status.** The documents describe intended behavior. Decisions define the v1 target. Proposed choices need validation. Open questions belong to the relevant prototype. Future options carry no implementation commitment.
