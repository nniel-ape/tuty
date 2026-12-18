# Tuty

Tuty is a native, terminal-first workspace for long-running shells, AI agents, code navigation and Git. Start an agent in one pane, follow a build in another and review the diff in an overlay. Move the editor beside the agent without losing your edits.

**Status — macOS terminal prototype.** A local server owns terminal sessions and a native window displays one session at a time.

The first release targets macOS using Rust and GPUI. A separate local server keeps terminal sessions alive across GUI restarts. Linux is a future target.

## Run the prototype

With full Xcode and its Metal Toolchain installed, build the workspace and start the app:

```sh
cargo build --workspace --locked
target/debug/tuty
```

The client starts the local server on demand. Close the window to detach. Open a specific session or terminate it from the CLI:

```sh
target/debug/tuty session create
target/debug/tuty session list
target/debug/tuty open --session <id>
target/debug/tuty session terminate <id>
```

See [prototype verification](docs/terminal-prototype.md) for the smoke test and outstanding checks.

## Reading guide

| Document | What it covers |
| --- | --- |
| [Product](docs/product.md) | Daily workflows and release boundaries |
| [Architecture](docs/architecture.md) | Process ownership, stack and reconnection |
| [Workspace](docs/workspace.md) | Tabs, splits, overlay and focus |
| [Extensions](docs/extensions.md) | Native crates, Editor, Git and future runtimes |
| [Automation](docs/automation.md) | CLI examples, events and hooks |
| [Design](docs/design.md) | Visual language and keyboard interaction |
| [Roadmap](docs/roadmap.md) | Prototypes, delivery order and acceptance checks |

**Decision status.** The documents describe intended behavior. Decisions define the v1 target. Proposed choices need validation. Open questions belong to the relevant prototype. Future options carry no implementation commitment.
