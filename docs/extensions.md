# Extensions

## Decisions for v1

Compile trusted native Rust crates into Tuty. Register them at build time through a small internal interface. The first extensions are Editor and Git. The built-in terminal follows the same [placement rules](workspace.md).

Keep three responsibilities separate.

| Responsibility | Owner |
| --- | --- |
| Identify a surface, place it, switch focus and route commands | Application |
| Register a content type, commands, title, icon and status, manage content state and handle close requests | Extension |
| Create and attach the native GPUI view and translate lifecycle events | GUI integration |

The workspace model stores IDs and placement independently of concrete GPUI views. Supply shared services through application and workspace context. Extensions should not need to navigate the window hierarchy.

Create an instance once, then show, focus, blur, hide or move it as needed. On close, let the instance resolve pending edits or cancel. Allow each type to describe the state it can save and restore. Moving a live instance must work without serializing and rebuilding it.

**Acceptance example.** Edit a file in the overlay, switch to Git, return to Editor, move it beside a terminal and then into a full tab. Verify the same buffer, unsaved text, selection and cursor throughout.

## Editor

Provide a file tree, quick file search, project text search, syntax highlighting, editing and saving. Retain open files and cursor positions. Support LSP diagnostics, hover and go to definition. Keep basic editing available when a language server is missing.

Evaluate a ready-made native editor first. GPUI Component / GPUI Kit are research leads. Verify exact project identities, dependency compatibility, licensing, large-file behavior, Unicode editing and the integration work required for LSP before choosing. Exercise Rust with rust-analyzer and Go with gopls. Defer completion, refactoring and broader IDE features.

## Git

Show working tree changes, staged and unstaged diffs, history, a commit graph and commit details. Support branch listing, creation and switching, stage, unstage, commit, fetch, pull and push. Open a file at the relevant line in Editor from a working tree diff.

Use system Git with the user's configuration and authentication. Show command failures and refresh repository state after operations. Leave complex rebases and conflict resolution to external tools.

## Future extension runtimes

Preserve the option to install extensions independently of rebuilding Tuty. A future integration could host GPUI Shell, WebAssembly, WebKit or an external process communicating over IPC. These are candidates with different rendering and execution needs. None is a v1 dependency.

Each future integration must demonstrate placement, focus, input, lifecycle and state handling. Evaluate trust, permissions, isolation and distribution when selecting a runtime. Defer a public SDK, stable ABI, dynamic loaders and marketplace. The native interface remains free to evolve.
