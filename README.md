# Tuty

Tuty is a native, terminal-first workspace for long-running shells, AI agents, code navigation and Git. Start an agent in one pane, follow a build in another and review the diff in an overlay. Move the editor beside the agent without losing your edits.

**Status — daily-use macOS terminal milestone.** Tuty supports persistent shells, workspaces, tabs, resizable splits, a workspace overlay, and CLI automation.

## Build and run

With full Xcode and its Metal Toolchain installed:

```sh
scripts/build-app.sh
open target/Tuty.app
```

Open **Tuty.app** from Finder for direct launch. On first launch, Tuty opens a shell in your home directory. Use **⌘T** to add a terminal tab. Use **Open Project…** to add another project, **⌘D** to split the active tab and **⇧⌘P** to find commands and tabs across projects. Closing the window leaves the server and its shells running. This build requires a version 3 server. Finish running work before manually restarting a server from an older build.

```sh
target/debug/tuty tree --json
target/debug/tuty session list
target/debug/tuty open --session <id>
target/debug/tuty session terminate <id>
```

See [automation](docs/automation.md) for headless workflows and [verification](docs/terminal-prototype.md) for the native and load checks.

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
