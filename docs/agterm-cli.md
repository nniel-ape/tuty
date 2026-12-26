# AGTerm local CLI coverage

Baseline: the 160 leaf commands in the installed AGTerm 0.47.2 CLI help. Existing entries can cover a subset of the reference options. Follow the local command syntax in [Automation](automation.md).

| AGTerm command | Tuty command | Coverage |
| --- | --- | --- |
| `ask cancel` | `tuty ask cancel` | Pending |
| `ask open` | `tuty ask open` | Pending |
| `ask result` | `tuty ask result` | Pending |
| `browser clear` | `tuty browser clear` | Pending |
| `browser links` | `tuty browser links` | Pending |
| `catalog op` | — | Remote transport or companion client |
| `catalog subscribe` | — | Remote transport or companion client |
| `clipboard set` | `tuty clipboard set` | Pending |
| `config reload` | `tuty reload-config` | Existing partial equivalent |
| `dashboard` | `tuty dashboard` | Pending |
| `events` | `tuty events` | Available, including topic filters and run cursors |
| `font dec` | `tuty font dec` | Pending |
| `font inc` | `tuty font inc` | Pending |
| `font reset` | `tuty font reset` | Pending |
| `hooks list` | `tuty hooks list` | Available with the trusted Tuty configuration |
| `hooks reload` | `tuty hooks reload` | Available with the trusted Tuty configuration |
| `keymap check` | `tuty keymap check` | Pending |
| `keymap list` | `tuty commands` | Existing partial equivalent |
| `keymap reload` | `tuty keymap reload` | Pending |
| `keymap run` | `tuty run` | Existing partial equivalent |
| `msg ack` | `tuty msg ack` | Available (see Automation for syntax) |
| `msg read` | `tuty msg read` | Available with waiting and optional atomic acknowledgement |
| `msg send` | `tuty msg send` | Available by session, split peer, workspace or all local sessions |
| `notify` | `tuty session notify` | Existing partial equivalent |
| `paste receive` | — | Remote transport or companion client |
| `phone list` | — | Remote transport or companion client |
| `phone pair` | — | Remote transport or companion client |
| `phone push` | — | Remote transport or companion client |
| `phone remove` | — | Remote transport or companion client |
| `pick cancel` | `tuty pick cancel` | Pending |
| `pick open` | `tuty pick open` | Pending |
| `pick result` | `tuty pick result` | Pending |
| `quick text` | `tuty quick text` | Available for the visible or hidden Quick Terminal |
| `quick type` | `tuty quick type` | Available with text or stdin, including while hidden |
| `quick visibility` | `tuty quick visibility` | Pending |
| `recent clear` | `tuty recent clear` | Available for the local history |
| `recent list` | `tuty recent list` | Available for recently closed tabs and projects |
| `recent open` | `tuty recent open` | Available by ID, unique prefix or most recent |
| `remote list` | — | Remote transport or companion client |
| `restore capture` | `tuty restore capture` | Pending |
| `restore clear` | `tuty restore clear` | Pending |
| `restore mode` | `tuty restore mode` | Pending |
| `server install` | — | Remote transport or companion client |
| `session background clear` | `tuty session background clear` | Pending |
| `session background color` | `tuty session background color` | Pending |
| `session background image` | `tuty session background image` | Pending |
| `session background text` | `tuty session background text` | Pending |
| `session close` | `tuty session close` | Available for checked local tab closure, batches and explicit undo grace |
| `session collapse` | `tuty session collapse` | Pending |
| `session context` | `tuty session context` | Available as durable tab title detail |
| `session convert` | `tuty session convert` | Pending |
| `session copy` | `tuty session copy` | Pending |
| `session detach` | — | Remote transport or companion client |
| `session duplicate` | `tuty session duplicate` | Available for a fresh local shell beside the source tab |
| `session expand` | `tuty session expand` | Pending |
| `session flag` | `tuty session flag` | Pending |
| `session focus` | `tuty session focus` | Available for side-by-side panes |
| `session go` | `tuty session go` | Partial: next, prev, first, last and numeric selection |
| `session hud close` | `tuty session hud close` | Pending |
| `session hud open` | `tuty session hud open` | Pending |
| `session hud update` | `tuty session hud update` | Pending |
| `session info` | `tuty session info` | Pending |
| `session lead` | — | Remote transport or companion client |
| `session move` | `tuty session move` | Available for local whole-tab moves, anchors and ordered batches |
| `session new` | `tuty session new` | Available with workspace ID, relative placement and background creation |
| `session overlay changes` | `tuty session overlay changes` | Pending |
| `session overlay close` | `tuty session overlay close` | Pending |
| `session overlay copy` | `tuty session overlay copy` | Pending |
| `session overlay expand` | `tuty session overlay expand` | Pending |
| `session overlay files` | `tuty session overlay files` | Pending |
| `session overlay follow` | `tuty session overlay follow` | Pending |
| `session overlay hide` | `tuty session overlay hide` | Pending |
| `session overlay navigate` | `tuty session overlay navigate` | Pending |
| `session overlay open` | `tuty session overlay open` | Pending |
| `session overlay page-attach` | — | Remote transport or companion client |
| `session overlay page-serve` | — | Remote transport or companion client |
| `session overlay reload` | `tuty session overlay reload` | Pending |
| `session overlay resize` | `tuty session overlay resize` | Pending |
| `session overlay result` | `tuty session overlay result` | Pending |
| `session overlay run-job` | — | Remote transport or companion client |
| `session overlay search` | `tuty session overlay search` | Pending |
| `session overlay show` | `tuty session overlay show` | Pending |
| `session overlay submit` | `tuty session overlay submit` | Pending |
| `session overlay text` | `tuty session overlay text` | Pending |
| `session overlay toggle` | `tuty session overlay toggle` | Pending |
| `session overlay wrap` | `tuty session overlay wrap` | Pending |
| `session paste` | `tuty session paste` | Available with local clipboard or stdin |
| `session progress` | `tuty session progress` | [OSC 9;4 and all five states](automation.md#terminal-progress) with session ID targeting |
| `session reattach` | — | Remote transport or companion client |
| `session rename` | `tuty session rename` | Available with session ID targeting |
| `session resize` | `tuty session resize` | Available with Tuty divider limits |
| `session restart` | `tuty session restart` | Pending |
| `session restore` | `tuty session restore` | Pending |
| `session reveal` | `tuty session reveal` | Available in Finder |
| `session scratch` | `tuty session scratch` | Pending |
| `session search` | `tuty session search` | Pending |
| `session seen` | `tuty session seen` | Available for the selected or specified terminal notification |
| `session select` | `tuty session select` | Available with session ID targeting |
| `session select-all` | `tuty session select-all` | Pending |
| `session split close` | `tuty session split close` | Available with checked close and explicit force |
| `session split visibility` | `tuty session split visibility` | Available with both divider orientations |
| `session status` | `tuty session status` | Existing partial equivalent |
| `session swap` | `tuty session swap` | Available for side-by-side panes |
| `session text` | `tuty session text` | Partial equivalent with session ID, viewport, full buffer and last N lines |
| `session tint` | `tuty session tint` | Pending |
| `session type` | `tuty session type` | Partial equivalent with session ID and text or stdin |
| `session undo` | `tuty session undo` | Available within the local close grace period |
| `session wait` | `tuty session wait` | Available (see Automation for syntax) |
| `sidebar collapse` | `tuty sidebar collapse` | Available for the shared workspace sidebar |
| `sidebar density` | `tuty sidebar density` | Pending |
| `sidebar expand` | `tuty sidebar expand` | Available for the shared workspace sidebar |
| `sidebar flagged-layout` | `tuty sidebar flagged-layout` | Pending |
| `sidebar mode` | `tuty sidebar mode` | Pending |
| `sidebar visibility` | `tuty sidebar visibility` | Pending |
| `sidebar width` | `tuty sidebar width` | Pending |
| `sidebar workspace-weight` | `tuty sidebar workspace-weight` | Pending |
| `surface cursor` | `tuty surface cursor` | Available for live and archived terminal viewports |
| `surface zoom` | `tuty surface zoom` | Pending |
| `terminfo install` | — | Remote transport or companion client |
| `theme list` | `tuty theme list` | Pending |
| `theme set` | `tuty theme set` | Pending |
| `tree` | `tuty tree` | Existing partial equivalent |
| `update check` | `tuty update check` | Pending |
| `version` | `tuty version` | Pending |
| `window close` | `tuty window close` | Pending |
| `window delete` | `tuty window delete` | Pending |
| `window fullscreen` | `tuty window fullscreen` | Pending |
| `window go` | `tuty window go` | Pending |
| `window list` | `tuty window list` | Pending |
| `window minimize` | `tuty window minimize` | Pending |
| `window move` | `tuty window move` | Pending |
| `window new` | `tuty window new` | Pending |
| `window remote dismiss` | — | Remote transport or companion client |
| `window remote open` | — | Remote transport or companion client |
| `window rename` | `tuty window rename` | Pending |
| `window resize` | `tuty window resize` | Pending |
| `window select` | `tuty window select` | Pending |
| `window zoom` | `tuty window zoom` | Pending |
| `workspace collapse` | `tuty workspace collapse` | Available with persisted disclosure |
| `workspace delete` | `tuty workspace delete` | Alias of workspace close for empty workspaces |
| `workspace detach` | — | Remote transport or companion client |
| `workspace expand` | `tuty workspace expand` | Available with persisted disclosure |
| `workspace filter` | `tuty workspace filter` | Pending |
| `workspace flag` | `tuty workspace flag` | Pending |
| `workspace focus` | `tuty workspace focus` | Pending |
| `workspace go` | `tuty workspace go` | Available with Tuty focus restoration |
| `workspace move` | `tuty workspace move` | Available for local workspace ordering |
| `workspace new` | `tuty workspace new` | Available as an alias of workspace create |
| `workspace reattach` | — | Remote transport or companion client |
| `workspace rename` | `tuty workspace rename` | Existing partial equivalent |
| `workspace select` | `tuty workspace select` | Existing partial equivalent |
| `workspace tint` | `tuty workspace tint` | Pending |
| `zmx attach` | — | Remote transport or companion client |
| `zmx kill` | `tuty session owner kill` | Pending |
| `zmx list` | `tuty session owner list` | Pending |
| `zmx present` | — | Remote transport or companion client |
| `zmx prune` | `tuty session owner prune` | Pending |
| `zmx reset` | `tuty session owner reset` | Pending |
| `zmx screen` | `tuty session owner screen` | Pending |
| `zmx tree` | `tuty session owner tree` | Pending |
