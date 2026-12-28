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

A surface registration can contribute multiple Extension Bar items. Each item has a stable key, its own display defaults and optional background status reader or popover. An item meets **When Active** when it reports activity in its status or its work surface has focus. The extension supplies the popover content. The host chooses the slot and anchor, closes the popover on context changes and validates the workspace before opening the tool.

A native contribution can register commands, panel items, or both without creating a surface. Application contributions start with the app and share one instance across windows. Window contributions follow the window. Workspace and tab contributions are created on first use and follow their corresponding layout IDs. Switching panels preserves the instance. The application observes layout changes even while its windows are closed and releases instances whose owners disappear. The command palette and panel recheck the contribution's scope before dispatch.

Create an instance once, then show, focus, blur, hide or move it as needed. On close, let the instance resolve pending edits or cancel. Allow each type to describe the state it can save and restore. Moving a live instance must work without serializing and rebuilding it.

**Acceptance example.** Edit a file in fullscreen, switch to Git, return to Editor, move it beside a terminal and then into a full tab. Verify the same buffer, unsaved text, selection and cursor throughout.

## Editor

The application registers `tuty-editor` through the `tuty-extension` host contract. The server persists the surface and its placement. Open documents, selections, previews and language services belong to the live GUI. Save edits before restarting the app. A checked close asks about unsaved files before stopping a sibling session. If a different window closes the editor, **Reopen** restores the local view to its workspace. **Review changes…** opens the same editor in a dialog even after another client has removed the workspace. Copy your edits there or choose **Save or discard…**. A save conflict leaves the dialog open with the error and the draft. Unchecked terminal close commands cannot remove a native surface.

| Task | Control |
| --- | --- |
| Open Editor, find a file, search project text | **⌥⌘E**, **⌘P**, **⇧⌘F** |
| Show or hide the file tree | **⌘B** |
| Reveal the active file in the tree | **⌥⌘R** |
| Show the active file in Git Changes | **⇧⌥⌘D** |
| Save or close the current document | **⌘S**, **⌘W** |
| Save all modified documents | **⌥⌘S** |
| Reopen the last closed tab | **⇧⌘T** |
| Switch between recently used documents | **⌃⌥Tab**, then use the arrows and Return |
| Go back or forward through editor locations | **⌥⌘[**, **⌥⌘]** |
| Preview a Markdown buffer, including unsaved edits | **⇧⌘M**. Use the wheel, arrows, Page Up, Page Down or **⌘↑** and **⌘↓** to scroll |
| View images and PDFs | Open the file, then use the zoom and fit controls. Left and Right change PDF pages |
| Inspect a symbol | Hover or press **⌘K** |
| Go to a line or column | Click the cursor position or press **⌃G**. Enter a line or a line and column such as `12:4` |
| Go to a definition | **F12** or Command-click a resolved symbol |
| Review diagnostics | Click the language server in the status bar or press **⇧⌘M** in a source file. **F8** and **⇧F8** cycle through diagnostics |
| Restart a language server | Use **Restart language server** in the palette or click its offline indicator |

With no document open, use **New File…** to create a file at the workspace root. The toolbar and empty view read **Find file** and **Search project** shortcuts from the host as they render. Resetting a shortcut restores the default shown above.

The status bar shows line endings and the number of characters and lines selected. Click the path to reveal the file in the project tree. For a file outside the project, clicking the path copies its full path. The editor identifies files while opening them and offers a copy action on error messages.

The file tree dims names that Git ignores and marks changed files and unsaved buffers. External changes refresh the expanded tree. Use the tree header to create files and folders or collapse the tree. Drag the divider to resize it. The file menu offers Rename, Move to Trash, Copy Path, Copy Relative Path, Reveal in Finder and Open in Terminal. Moving a file to Trash leaves its unsaved buffer open. Opening a terminal this way starts a new Tuty shell in the selected directory.

Quick Open lists recently used files before the rest of the project when the query is empty. Project text search includes unsaved drafts. Use **Case Sensitive**, **Whole Word** or a file glob such as `*.rs` to narrow results. Each result highlights its match. Press **⇧⌘F** again after opening a result to return to the same query, selection and scroll position. If a draft edit invalidates a selected match, use **Refresh search** to update the results. Search reports disk files skipped above 4 MiB.

Tabs with the same filename show the parent path needed to tell them apart. Drag tabs to reorder them within the pinned or unpinned group. The tab menu offers Pin Tab, Close Others, Close to Right and Copy Path. Pinned tabs stay open when closing groups of tabs.

Workspace terminals recognize local paths, line and column suffixes, GitHub line anchors and OSC 8 links. Command-click opens web links and local HTML files (`.html` and `.htm`) in the default browser. Local HTML links retain queries and fragments, for example `page.html?lang=en#intro`. Quote plain paths with spaces or use a percent-encoded local `file://` URL. In plain text a literal filename such as `page.html#intro` takes precedence in the same directory. In file URLs encode filename characters `#` and `?` as `%23` and `%3F`.

Hold Command over a wrapped link to underline its visible fragments. Click any underlined fragment to open the full target. This includes indented continuations that Codex prints for long paths.

Command-clicking Markdown files (`.md`, `.markdown`, `.mdown`) opens the native Editor preview of the current buffer, including unsaved edits. Use **⇧⌘M** to edit it. Heading fragments open the preview without jumping to the heading. Explicit source locations such as `page.html:42:3` and `notes.md#L42` open the editor at the requested position. Other files retain their usual editor behavior.

In a [Layout](workspace.md#layouts), Markdown opens in the clicked terminal’s workspace. Select the Layout in the sidebar or with Control-Tab to return to its terminals.

For relative paths the server samples the shell's working directory when it reads the output. Synchronized terminal updates use the directory when the parser applies the buffered batch. The directory follows the text through scrolling and reflow. A command that switches directories several times in one read or changes directory only in a child can still need an absolute path or a file URL. The workspace root is the last lookup location. The built-in handlers do not execute shell commands.

The editor reads UTF-8 files up to 32 MiB. Clean buffers reload after an external edit and keep their cursor and selection coordinates where possible. Saving uses a temporary file beside the original, preserves the executable bit, UTF-8 BOM and existing line endings, including mixed CRLF and LF, and checks for external edits before replacing the file. Undo and redo restore the line endings of removed rows, even after a save. Each direction keeps up to 32 MiB of newline markers. New lines inherit a neighboring style. When a file changes while it has unsaved edits, **Reload** asks before discarding them, **Save As** writes them to a new file, and **Compare** shows the draft alongside the disk changes.

For language services, install `rust-analyzer` for the project's Rust toolchain or `gopls` for Go. Tuty starts the appropriate executable over stdio when opening a source file inside a Cargo or Go project. It checks manifests within the workspace root and shares a server across open project files. Restarting a server reopens each file with its current edits. Closing the last file shuts down its server. Use trusted workspaces, as language servers can invoke project build tools. Both servers are optional. Missing servers leave ordinary editing and syntax highlighting available. Tuty extends the inherited PATH with common Cargo, Go and Homebrew binary directories. Set `TUTY_RUST_ANALYZER` or `TUTY_GOPLS` in the GUI environment to select an executable.

The editor uses the native GPUI Kit 1.0.0 component (Apache-2.0) on the same GPUI revision as the workspace. Its Tree-sitter integration supplies syntax highlighting. Kit constrains the Go grammar to the compatible 0.23 series. Revisit that dependency when Kit supports the current grammar. The host supplies project discovery, file operations, LSP synchronization, UTF-16 conversion and cross-document navigation. Completion and refactoring remain outside v1.

## Git

**⌥⌘G** opens `tuty-git`, a separate native extension for the working tree containing the workspace root. Changes on disk and changes in the index have separate rows. Files with conflicts have their own group. Use trusted repositories. Tuty uses the Git executable on the GUI's PATH with your Git configuration, hooks and credential helpers. Commands run on a worker with terminal prompts disabled. A read has a 20 second deadline, each write command has a five-minute deadline. Each read is limited to 8 MiB and a single patch to 50,000 lines.

| Task | Control |
| --- | --- |
| Refresh from disk | **⌘R**. The view also refreshes on reveal and for external changes while visible, retaining the viewport for an unchanged patch |
| Browse changes | Scroll through one diff with file headers for Conflicts, Unstaged and Staged. **⌘B** toggles the file list. Click a file or use Up and Down to jump to its section and resume its saved position. **F7** and **⇧F7** navigate changes |
| Switch between unified and split views | **⇧⌘D**. Use the diff toolbar for full context or line wrapping |
| Open the working file | **⌘Enter** opens the file. Command-click or double-click a line to jump there. For staged changes, Tuty maps the selected line through any unstaged edits |

When the working tree is clean, **View Commit History** opens History. If the workspace has no repository, use **Refresh Repository** after initializing one.

History searches the reachable history by commit message, author, hash and refs. Use **Load older** to show more matches. The commit menu copies the short hash, full hash or message. History shows a continuous diff for the selected commit and remembers each file's position. Switching between Changes and History keeps the selection and viewport in each. The file header's context menu copies its full working path. In History, **Open working file** opens the current version when it exists.

In **Changes**, use **+** and **−** on a row to stage or unstage that file. Command-click selects multiple files in a group and Shift-click selects a range. Use **Stage** or **Unstage** for the selection. Filter by path or filename. Group headings collapse their rows, and their **Stage All** and **Unstage All** buttons use the visible group. The list shows line counts for available text diffs. The file menu opens the working file, copies its path or reveals it in Finder.

Stage rechecks the selected disk contents and associated index entry. If they changed, Tuty refreshes the view so you can review the new version. If Editor has an unsaved draft, Git shows an indicator and asks before staging the disk version. Saving in Editor refreshes the visible Git view. A rename affects both paths. Use Lazygit or Git to stage an embedded repository. **Commit…** opens an inline form with a subject, optional description, subject length and staged-file count. **⌘Return** submits it. **Escape** or **Cancel** hides the form and keeps the draft. Tuty rechecks the branch, HEAD and staged object IDs and modes before running standard Git. If it detects a change, it refreshes the panel and keeps the message. External processes can still change state after these checks. Git hooks run with the normal index.

**Fetch** updates refs from the upstream remote, or from origin or the sole configured remote when no upstream is set. **Pull** fetches the configured upstream and permits only a fast-forward, with no automatic stash and protection for ignored files. **Push** sends the current branch to the displayed upstream, with force, automatic tags and submodule pushes disabled. Use **Lazygit** for an interactive login, first publication, branch switching or conflict resolution.

Click Git in the Extension Bar, the pinned title bar or either overflow menu to open or focus Git and dismiss Dashboard. Clicking again keeps Git open. The bar still shows Git status. To see quick actions first, turn on **Settings → Extensions → Show Git popup on click**. This global setting takes effect immediately and defaults to off. Choose **Open Git** in the popup to open the full view.

The Git popup offers Fetch, Pull, Push and switching between local branches. Confirm the displayed destination to submit a write. Git rechecks the project's worktree before starting and rejects Push if the configured effective push URLs changed. Switching checks the original HEAD and the target branch, requires other Git operations to be finished, and protects conflicting worktree changes and ignored files. Save any Editor drafts inside the repository before switching. The popover shares the same Git write queue as the full Git view and reports results for the originating worktree.

Tuty runs one write at a time per repository across app processes and linked worktrees. It coordinates writes through an advisory file lock in the common Git directory. An accepted write runs to completion after its view closes. Normal app exit waits for accepted writes. Active views refresh after it completes. On a rejected commit, the submitted message can be recovered by reopening **Commit…** in the same app process. Check the refreshed status and Git diagnostics before retrying a failed or interrupted operation.

## Usage Limits

Click **Usage Limits** in the Extension Bar to check the remaining percentage and reset time for the Codex subscription windows available to your account. Tuty reads the current ChatGPT account from the installed Codex CLI. If prompted, run `codex login` in a terminal and click **Refresh**. Opening the popup or clicking **Refresh** joins an in-progress read or requests a fresh one when the provider is available. All windows and popups share one cache and one request per provider.

Use **Settings → Extensions** to enable or disable Usage Limits for the application. Use **Settings → Extension Bar** or the project bar layout to place it. Choose **Icon & Status** or **Text** to see each window of the main Codex quota. **Icon & Badge** and **Indicator** show the lowest remaining percentage across those windows. Inline displays refresh about once a minute while enabled in a window. **Icon** does not start background polling. Closing a popup leaves a shared read running if an inline display or another popup still needs it. Tuty cancels the read when its last consumer goes away. **On Attention** is available in the inline modes and shows the item when the lowest displayed balance reaches or falls below **Settings → Extensions → Usage Limits → Low quota warning**. The default is 0% (exhausted). Set `warning_threshold` to an integer from 0 to 100 in the `[usage_limits]` section of `~/Library/Application Support/Tuty/settings-v2.toml`. If you set `TUTY_SETTINGS`, edit the file it specifies instead. Unknown balances never trigger attention. Changing the threshold updates the cached display without requesting new data or enabling a disabled extension.

While an inline display is enabled, Tuty makes up to five automatic retries after a temporary failure, with shared cooldowns of 2, 4, 8, 16 and 32 seconds after each failed read. Opening the popup and clicking **Refresh** respect the same cooldown. If all five fail, Tuty clears the stale quota and waits a minute before starting another cycle. Text and badges prefix the last known quota with `~` while that reading is usable. The tooltip identifies the stale reading and explains the failure. In Indicator mode, check the tooltip for the freshness of the bar. Cached quota expires when a reported quota window resets or the reading reaches three and a half minutes old. An idle popup shows the expiration and offers Refresh. Tuty also clears the old balance when Codex is missing, the account is signed out or Codex reports no main subscription quota. The popup shows the same quota and failure as the inline display, along with any additional quota groups returned by the provider.

## Future extension runtimes

Preserve the option to install extensions independently of rebuilding Tuty. A future integration could host GPUI Shell, WebAssembly, WebKit or an external process communicating over IPC. These are candidates with different rendering and execution needs. None is a v1 dependency.

Each future integration must demonstrate placement, focus, input, lifecycle and state handling. Evaluate trust, permissions, isolation and distribution when selecting a runtime. Defer a public SDK, stable ABI, dynamic loaders and marketplace. The native interface remains free to evolve.
