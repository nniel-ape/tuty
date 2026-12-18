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

Native IME composition and system clipboard interactions still need manual verification. The wider stage 0 checks include frame timing, sustained performance with dozens of sessions, comparison with incremental screen updates and a compatible editor prototype.
