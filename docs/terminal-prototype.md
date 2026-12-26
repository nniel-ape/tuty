# Terminal verification

Each terminal helper owns its PTY, emulator and scrollback. A workspace window restores its layout and reconnects to live terminals. A dedicated window can also open a specific session by ID.

Run `make verify` for formatting, workspace checks, tests and Clippy. The following native suites require a logged-in macOS desktop, the Xcode Metal Toolchain and Python 3.11 or newer. Each target builds the workspace with the debug UI driver and runs hidden windows against private sockets and temporary settings.

| Target | Scenarios |
| --- | --- |
| `make verify-ui` | Workspace, auxiliary windows, extension bar, dashboard, project configuration, interaction and settings, multiselect, Undo, splits, Layouts, titles, navigation, new tabs, terminal links and find, preferences, usage limits and Inbox |
| `make verify-integration` | Native PTY reattachment and recovery, CLI automation, commands and hooks, peer launch, Codex status, mail and goals |
| `make verify-load` | Interactive input under scrolling, background title updates, the 32-PTY load test and responsiveness with 50 active PTYs |
| `make verify-all` | `make verify`, then UI, integration and load in sequence with one driver build |

Integration also requires Vim, htop and a Codex CLI supporting the app-server daemon and goals on `PATH`. The Codex scenarios use temporary homes and loopback model servers without accounts. The goal scenario needs `websockets.sync.client.unix_connect`. The runner checks `python3` first and then tries `uv run --offline --no-python-downloads --no-project --with websockets python` using the local cache. Missing prerequisites fail the suite. Dedicated Git, Editor, LSP and mixed-agent scenarios remain separate.

`sh scripts/check_terminal.sh` runs `make verify-all`. Add `--trace` to bring the isolated native PTY test window to the foreground for a five-second Metal System Trace. Native scripts print local artifact directories for screenshots and results. The trace run also saves the Instruments recording and exported event tables. Trace files can include system events from other apps. Keep them local unless reviewed before sharing.

Set `TUTY_TEST_DARK_THEME` to a theme name from an installed Zed extension to exercise the theme picker and capture its preview. Normal smoke runs request hidden windows and use the debug driver to render them offscreen. The trace scenario explicitly requests foreground presentation.

The workspace scenario uses two projects with identically named tabs. It drags the divider, navigates through the palette, moves a live terminal through the split and overlay, and verifies the actual receiving session after reopening the window. Server integration tests restart the daemon with the same state directory to exercise cold restoration. They also change the live shell directory before restart and verify that the replacement shell starts in that directory with a fresh ID.

`scripts/interaction_smoke.py` drives the native controls with the same opt-in debug driver. It checks cold and cached tab geometry, hover delays, right-click targets, text selection, rename and cancellation, compact settings, scrolling, both dividers and the overlay picker. It sends input through the focused view and verifies which PTY received it. A mouse-reporting client checks for a single right-button press and release. Separate close scenarios check an idle shell, a split with a running command, cancellation, stopping one pane, stopping the whole tab and reopening the window.

The server tests exercise foreground and background jobs, a replacement session while confirmation is pending, a failed layout save and a restart after an explicit close. Run all destructive scenarios with a private socket and temporary shells.

A daily-use milestone run on macOS 27.3 passed the native workspace, CLI and hook scenarios. The 32 background PTYs completed in 3.31 seconds. The median time from input to a matching foreground snapshot was 28.9 ms alone and 29.5 ms during that workload.

### Interactive terminal latency

Run `make test-interactive` for the optimized hidden-window check. It enables the UI driver and the assertions required by its reflection macros. Use `make app` for the normal release bundle without instrumentation.

The fixture enables mouse reporting and writes a timestamp when its raw PTY reader receives a key. The driver sends 12 or 20 wheel commands of 20 lines each, immediately types one key, then sends 40 more. The check verifies delivery and order, records the first key separately and reports p95 for the remaining 40. A cursor movement identifies the corresponding GPUI paint. These timings start at driver dispatch and exclude hardware keyboard and display presentation latency. Another scenario checks three title changes in a background tab while a different tab remains selected.

In three local optimized runs at 160×45, both 240 and 400 mouse reports arrived with all 41 keys every time. Across those runs p95 ranged from 0.59 to 2.88 ms to the child and from 1.79 to 7.61 ms to paint including the first key. The frame codec test at that size measured 101,596 bytes for a snapshot and 2,760 bytes for a single character edit. The historical control API snapshot timings above measure a different path.

### Input and editor checks

The GPUI test platform supplies an isolated clipboard. The test copies a terminal selection containing a wide glyph and a combining character, then checks the paste command sent to the same session. A second test drives the same text input handler used by the terminal view. It checks that marked text and canceled composition do not send input and that committed text sends exactly one request. These checks use the GPUI test platform. Exercising an actual macOS input method and AppKit's system pasteboard remains separate.

The native [editor](extensions.md#editor) uses GPUI Kit on the same GPUI revision. The headless large-file test renders a 100,000-line buffer, moves the cursor to the end and inserts Unicode through GPUI key input. The native extension scenario moves a selected unsaved range between placements, edits and saves it, and follows a terminal link into the same editor. It also checks project search, Markdown scrolling, rotated PDF pages and image zoom. Editor tests drive GPUI's text input handler through both IME commit paths, compare mixed line endings after save, undo and redo, and check that provisional text is excluded from LSP snapshots.

After building with the UI driver, run `python3 -B scripts/lsp_smoke.py` with `gopls` and `rust-analyzer` available. The script creates disposable Go and Rust projects in directories with parentheses. It checks diagnostics, symbol popovers, edits, saving and cross-file definitions after a non-BMP character. A stdio observer records method names and process exit codes. The test verifies a shared process, restart, the shutdown and exit handshake on both last file close and **⌘Q**, and editing with a missing server.

Run `python3 -B scripts/lsp_smoke.py --many` to open 65 Go files, restart gopls and follow a definition from the first file to an unsaved declaration in the last one. The test then saves the change, closes each file and checks that the process exits.

Run `python3 -B scripts/lsp_smoke.py --lifecycle` to hold an F12 answer across a restart. The previous server's result must be ignored and the replacement's answer must open the target. An isolated test server also delays or withholds its shutdown response. Tuty waits for a clean exit and bounds the wait for a stalled process. On macOS the script also uses the driver's direct GPUI quit command and requests system termination by PID for the test window. It cancels with a dirty file, saves, retries and verifies both the protocol exchange and process exit. Hidden driver windows use the in-window GPUI prompt so the test cannot open a sheet on the desktop.

Run the native smoke from a macOS desktop session with Vim, htop and Python 3 installed:

```sh
cargo build --workspace --locked --features tuty-app/ui-driver
python3 scripts/smoke.py
```

The script uses isolated Unix sockets and prints the directory containing screenshots and results. It checks Unicode typing, window resize, scrollback, attachment to Vim and htop, and continued foreground output across both normal GUI exit and forced termination. It verifies the original shell PID, explicit session termination, reconnection after replacing the application and CLI behavior while the application is closed.

One debug run on an Apple M4 Pro with 24 GB RAM and macOS 27.3 used Rust 1.100.1, GPUI 0.3.0, GPUI Kit 1.0.0, Alacritty Terminal 0.26.0, portable-pty 0.9.0 and terminput 0.5.16.

| Observation | Result |
| --- | --- |
| Input to first matching IPC snapshot, ten shell commands at 80 × 24 | 27.3 ms median, 29.3 ms max |
| One full JSON snapshot, including its length prefix | 326,908 bytes |
| Driver screenshot round trip at 1000 × 700 logical pixels | 497.1 ms |
| Process sample immediately after the screenshot during foreground output | Server 18.7% CPU and 19 MiB RSS, GUI 105.4% CPU and 117 MiB RSS |

The IPC measurement includes polling and JSON decoding. The screenshot timing includes rendering, readback and writing a PNG. The CPU sample includes the screenshot workload. These figures do not establish native frame times or input-to-present latency.

## Background load and snapshot size

`make verify-load` runs `terminal_responsiveness.py --check` with the debug driver to catch blocking operations and partially published layout changes. For performance measurements, use an existing optimized build with `python3 -B scripts/terminal_responsiveness.py --bin target/release`. Point `--bin` at the directory containing the matching app, CLI and session helper if the build lives elsewhere.

Run `python3 -B scripts/terminal_load.py` against the debug workspace build. The workload keeps one foreground shell attached while 32 background PTYs each write 12,800 lines. One background subscriber requests a viewport and stops reading. The script checks that every background process exits successfully. It takes 20 input samples per scenario and estimates incremental traffic by serializing changed rows from consecutive foreground snapshots.

| Scenario | Median input to snapshot | Maximum | Full JSON snapshot median | Estimated row delta median |
| --- | ---: | ---: | ---: | ---: |
| Foreground shell only | 27.6 ms | 29.0 ms | 326,894 B | 41,223 B |
| Foreground shell and 32 background PTYs | 27.3 ms | 27.8 ms | 326,873 B | 41,221 B |
| Foreground viewport scrolling after load | 28.1 ms | 34.3 ms | 326,911 B | 313,485 B |

On the same machine, all background processes completed in 3.16 seconds. During output the server sampled at 118.2% CPU and 399 MiB RSS. The row estimates include a revision and screen metadata. They are byte counts from real screen pairs without an incremental sender or receiver. Row replacement reduces traffic for localized edits. A scrolling workload would benefit from representing the scroll itself.

The foreground trace recorded 103 Metal present requests for Tuty in five seconds of terminal output. The median interval between requests was 47.24 ms and the maximum was 100.03 ms. The foreground shell reached its IPC snapshot in 26.9 ms median. Separately, all 32 background sessions finished in 3.03 seconds and the foreground shell reached its IPC snapshot in 27.7 ms median under that load.

The frame trace reports intervals between Metal present requests for the Tuty process when the template emits those events. A missing series is reported as null. These intervals describe how often the app submits a frame. Measuring when an input becomes visible requires correlating that input with the compositor's presentation of the corresponding frame.
