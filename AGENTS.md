# Working on Tuty

Tuty is a terminal-first Rust application. The GUI can disappear while shells, agents and builds keep running. Preserve that property in every change.

## Before editing

1. Read [architecture](docs/architecture.md) and the relevant stage in the [roadmap](docs/roadmap.md). Inspect the nearest implementation, tests and Cargo manifests. Check the working tree if Git is available.
2. Identify who owns the state, which operation changes it and what observable behavior proves the change works. Follow the operation from its caller to its owner.
3. Choose the smallest existing module that owns the behavior. Add a module for a distinct responsibility. Add a crate only for a real dependency boundary, a separate executable or a built-in extension.
4. Work on the requested stage. Keep proposed technologies and future runtimes provisional. Do not scaffold later stages or turn a prototype into a production dependency without recording the evidence.

Write code, comments and project documentation in English. Keep unrelated edits out of the change.

## Independent review in AGTerm

When the user asks for Astra, a second review, or review in the right split, run `scripts/review-right.sh` from the implementation worktree. It opens the right AGTerm pane, runs a separate read-only Codex review with Astra at extra high reasoning effort (`xhigh`) on every round, and returns the report. Wait for the report before changing the diff. If AGTerm socket access is blocked by sandboxing, use the normal escalation path for the launcher.

The default review covers staged, unstaged and untracked changes in the worktree. Use `--commit SHA` for a specific commit or `--base BRANCH` for a branch comparison when that is the requested scope. If unrelated work overlaps the review scope, account for it when validating the findings and keep fixes limited to the requested task.

The implementing agent owns the review loop. Astra stays read-only and must never launch another review.

1. Check each finding against the current code. Identify a realistic trigger and concrete impact. Reproduce it or run a targeted test where practical. Before editing, briefly report what you confirmed, rejected or left unresolved and why.
2. Fix only confirmed, in-scope problems worth the cost and risk of the change. Skip speculative scenarios, style preferences and extremely rare, hard-to-reproduce cases with negligible impact. Investigate credible risks of data loss, security breaches or input reaching the wrong session even if rare. Revisit dismissed findings only when new evidence appears.
3. For validation-only requests, stop after the first report. When fixes are requested, apply the worthwhile fixes, add regression coverage and run the relevant checks. Then rerun `scripts/review-right.sh` on the updated worktree and repeat the assessment. For a commit review, use the default worktree review for follow-up fixes to avoid reviewing the unchanged SHA again.
4. Stop when no worthwhile fixes remain or after three review rounds by default. If the last round required fixes, run the checks and disclose that those edits received no further independent review. Report the round count, fixes, checks and any remaining risks.

## Version policy

- Start new workspaces with the latest stable Rust toolchain and the newest edition it supports. Use the matching Cargo, rustfmt and Clippy. Prefer the latest stable releases of build, development and CI tools.
- When adding or upgrading crates, check crates.io and upstream releases at decision time. Choose the newest stable versions that work together, including current major releases. Never infer the latest version from memory, cached packages or example projects.
- If compatibility requires an older release, or a required feature needs a prerelease or Git revision, document the blocker and when to revisit it. Pin Git dependencies to a commit. Keep nightly Rust opt-in for experiments.
- Record the tested toolchain in `rust-toolchain.toml`, use it in CI and commit `Cargo.lock`. Verify upgrades with the workspace checks below. Keep unrelated upgrades out of feature changes.

## Pre-release compatibility policy

Until the first stable release, Tuty does not require backward compatibility with previous development versions.

- Change configuration formats, persisted state, internal APIs, IPC protocols and CLI interfaces freely when improving the design.
- Do not introduce migrations, compatibility layers, legacy aliases or fallback paths solely to support previous development versions.
- Remove obsolete implementations and tests when replacing behavior.
- Prefer a clean implementation of the current design.
- Document breaking changes and any required manual reset or restart.
- Do not delete user data or terminate running sessions without explicit authorization.
- Preserve compatibility with external formats and protocols that Tuty intentionally supports.

Revisit this policy before the first stable release.

## Cargo workspace

Use stable Rust and a virtual workspace at the repository root. This is a placement guide for implementation, not a list of directories to create up front.

```text
Cargo.toml
Cargo.lock
crates/
  tuty-app/         GPUI application and composition of native extensions
  tuty-server/      session owner, workspace state, persistence and hooks
  tuty-cli/         command parsing and output for the tuty executable
  tuty-protocol/    shared wire messages, IDs and screen data
  tuty-terminal/    terminal emulation and engine-specific translation
  tuty-editor/      native editor extension and language services
  tuty-git/         native Git extension and repository operations
docs/
```

- Keep workspace membership, shared package metadata, edition and common lint policy at the root. Share dependency versions through workspace dependencies. Enable features where consumed. Keep test-only dependencies in dev-dependencies. Commit the workspace lockfile with application dependency changes.
- Keep executable entry points thin. Parse startup options, construct dependencies, run the application and map errors to exit status. Move reusable logic into modules. Add a library target when integration tests or another consumer need it.
- Use package names such as `tuty-server`, Rust paths such as `tuty_server` and the user-facing CLI name `tuty`. Distinguish the Cargo workspace from a user's project workspace.

## Dependency direction

| Change | Put it here | Keep out |
| --- | --- | --- |
| New CLI operation | CLI parsing and presentation, shared protocol message, server handler | Duplicated business rules in the CLI |
| Layout mutation | Server workspace model, GUI action and projection | GPUI objects in persisted state |
| Terminal escape handling | Terminal engine adapter | Alacritty types in IPC or views |
| Child exit or reconnect | Server session lifecycle | PTY ownership in a window |
| Focus, keybindings, drawing | App or owning extension view | Blocking I/O during render |
| Editor or Git behavior | Respective extension | Direct access to window internals |

Clients depend on the protocol. The server depends on the protocol and terminal engine. Keep the protocol independent of clients, server, engine, GPUI and storage. Keep socket I/O separate from message definitions. Extract a shared client library when GUI and CLI actually share connection logic.

The app constructs extensions. Extensions must not depend back on the app. When the second consumer needs the same host contract, extract the narrow shared types into a lower-level crate. Keep concrete native views on the GUI side. Never resolve a cycle by dumping unrelated types into a common crate.

## Modules and files

Organize by behavior. Start with one cohesive file and introduce child modules when responsibilities become independently understandable or testable. For example, a growing server might contain:

```text
src/
  main.rs
  session.rs          lifecycle, public operations and invariants
  session/
    pty.rs            child process and PTY handling
    attachment.rs     snapshot delivery and subscriber state
  workspace.rs        workspace operations
  workspace/
    layout.rs         split tree and placement rules
```

- Prefer `session.rs` with `session/*.rs` for new module trees. Respect an existing local convention. Declare children in the parent and expose a small intentional API.
- Keep a type, its constructors, methods and unit tests together while they describe one responsibility. A new method, enum or test rarely warrants its own file. Split by reason to change, never by a fixed line count.
- Keep helpers near their callers. Name modules for what they do, such as `selection`, `framing` or `keymap`. Avoid catch-all `utils.rs`, `common.rs`, `types.rs` and parallel folders of controllers, services and models.
- Default to private items and fields. Widen to `pub(super)`, `pub(crate)` or `pub` only for an actual caller. Re-export deliberate entry points. Avoid wildcard re-exports.
- Use Rust naming conventions. Prefer `session::Registry` over `session::SessionRegistryManager`. Document public contracts, invariants, failure conditions and non-obvious tradeoffs. Let straightforward code speak for itself.

## Rust implementation rules

- Give each mutable resource one clear owner. Borrow for local work, move values on ownership transfer and clone intentionally. Avoid cloning entire grids, buffers or workspace trees per frame.
- Use distinct ID newtypes for sessions, surfaces, tabs and workspaces. Use enums for mutually exclusive states. Enforce invariants in constructors and state transitions. Keep wire and storage conversions at their boundaries.
- Start with concrete types and functions. Introduce a trait for a meaningful substitution point or shared behavior. Keep the terminal adapter narrow. Defer generic plugin frameworks, dynamic loading and speculative backends.
- Return `Result` for recoverable failures and `Option` for normal absence. Preserve error causes and add context at boundaries. Use typed errors where callers must branch. Handle missing servers, closed sockets, invalid input and child exits without panicking. Reserve `expect` for documented invariants or tests.
- Keep blocking filesystem, process and socket work off the UI thread. Never hold a lock across an await or callback into external code. Give background tasks an owner, cancellation path and observable failure path.
- Bound queues and define slow-consumer behavior. A stalled client must not stop PTY reads. Resynchronize a stale display from a snapshot. Never silently drop input or redirect it to another session.
- Prefer safe Rust. Isolate unavoidable unsafe operations at the platform boundary and explain each safety invariant with a `SAFETY` comment. Keep macOS-specific code out of shared logic.

## Product invariants

- [Workspace](docs/workspace.md) — a surface can move between a tab, a split and the shared workspace overlay without being recreated. Keep IDs, focus restoration and dirty buffers intact. Hiding, disconnecting and terminating are distinct operations.
- [Extensions](docs/extensions.md) — native Rust crates in v1. GPUI Shell is a future candidate. Placement belongs to the host. Content belongs to the extension.
- [Automation](docs/automation.md) — target live IDs, restrict local socket access and load hooks only from trusted user configuration. Keep terminal contents and credentials out of routine logs.
- [Command palette](docs/architecture.md#command-palette) — register actions once. Reuse the same handler for menus, shortcuts and palette results. Keep search free of side effects.
- [Design](docs/design.md) — reuse tokens and components. Preserve keyboard navigation and terminal input when introducing shortcuts.

## Verification

Put private unit tests in the owning module under `#[cfg(test)]`. Group integration tests by public workflow in the owning crate's `tests/` directory. Use isolated temporary sockets, directories and repositories. Clean up child processes even after failure. Prefer explicit readiness signals and bounded waits over sleeps.

For a bug fix, reproduce the failure and add a regression test. For a behavior change, exercise the success path and the relevant failure or lifecycle transition. For example, moving a terminal must preserve its session ID and process, and closing an old target must never send input to its replacement.

Once Cargo manifests exist, run the affected package tests first, then the workspace checks from the root:

```sh
cargo fmt --all -- --check
cargo check --workspace --all-targets
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

For GUI, PTY or performance changes, exercise the corresponding roadmap scenario and report what was actually observed. For documentation-only changes, check links and consistency with the design. Update relevant docs when ownership, behavior or commands change. Report skipped checks and their reasons. Never claim a prototype, build or test succeeded without evidence.
