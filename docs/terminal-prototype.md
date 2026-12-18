# Terminal prototype verification

The prototype runs one terminal per macOS window. The server owns the PTY, emulator and scrollback. A window reconnects to an existing session by ID. After server loss, the old ID can no longer be attached.

Run the native smoke from a macOS desktop session with Vim, htop and Python 3 installed:

```sh
cargo build --workspace --locked --features tuty-app/ui-driver
python3 scripts/smoke.py
```

The script uses isolated Unix sockets and prints the directory containing screenshots and results. It checks Unicode typing, window resize, scrollback, attachment to Vim and htop, and continued foreground output across both normal GUI exit and forced termination. It verifies the original shell PID, explicit session termination, recovery after server loss and concurrent CLI startup.

One debug run on an Apple M4 Pro with 24 GB RAM and macOS 27.3 used Rust 1.100.1, GPUI 0.3.0, GPUI Kit 1.0.0, Alacritty Terminal 0.26.0, portable-pty 0.9.0 and terminput 0.5.16.

| Observation | Result |
| --- | --- |
| Input to first matching IPC snapshot, ten shell commands at 80 × 24 | 27.3 ms median, 29.3 ms max |
| One full JSON snapshot, including its length prefix | 326,908 bytes |
| Driver screenshot round trip at 1000 × 700 logical pixels | 497.1 ms |
| Process sample immediately after the screenshot during foreground output | Server 18.7% CPU and 19 MiB RSS, GUI 105.4% CPU and 117 MiB RSS |

The IPC measurement includes polling and JSON decoding. The screenshot timing includes rendering, readback and writing a PNG. The CPU sample includes the screenshot workload. These figures do not establish native frame times or input-to-present latency.

## Background load and snapshot size

Run `python3 -B scripts/terminal_load.py` against the debug workspace build. The workload keeps one foreground shell attached while 32 background PTYs each write 12,800 lines. One background subscriber requests a viewport and stops reading. The script checks that every background process exits successfully. It takes 20 input samples per scenario and estimates incremental traffic by serializing changed rows from consecutive foreground snapshots.

| Scenario | Median input to snapshot | Maximum | Full JSON snapshot median | Estimated row delta median |
| --- | ---: | ---: | ---: | ---: |
| Foreground shell only | 27.6 ms | 29.0 ms | 326,894 B | 41,223 B |
| Foreground shell and 32 background PTYs | 27.3 ms | 27.8 ms | 326,873 B | 41,221 B |
| Foreground viewport scrolling after load | 28.1 ms | 34.3 ms | 326,911 B | 313,485 B |

On the same machine, all background processes completed in 3.16 seconds. During output the server sampled at 118.2% CPU and 399 MiB RSS. The row estimates include a revision and screen metadata. They are byte counts from real screen pairs without an incremental sender or receiver. Row replacement reduces traffic for localized edits. A scrolling workload would benefit from representing the scroll itself.

Native IME composition and system clipboard interactions still need manual verification. Stage 0 also needs native frame pacing, input-to-present latency and a compatible editor prototype.
