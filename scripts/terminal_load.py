#!/usr/bin/env python3
"""Measure terminal IPC with a foreground shell and sustained background output."""
import argparse
import json
from pathlib import Path
import socket
import statistics
import struct
import subprocess
import tempfile
import time

from smoke import AppProcess, BIN, Wire, screen_with, until


def create(wire, program, args):
    return wire.request("create", {
        "cwd": "/tmp", "program": program, "args": args,
        "size": {"columns": 80, "rows": 24, "cell_width": 8, "cell_height": 16},
    })["value"]["id"]


def measure_input(wire, session, prefix, count=20):
    delays = []
    sizes = []
    row_updates = []
    previous = wire.request("screen", {"id": session, "revision": None, "scroll_offset": 0})["value"]
    for index in range(count):
        marker = f"{prefix}_{index:02}"
        octal = "".join(f"\\{ord(c):03o}" for c in marker)
        start = time.perf_counter()
        wire.request("input", {"id": session, "input": {"Text": f"printf '{octal}\\n'\r"}})
        current = until(lambda: screen_with(wire, session, marker))
        delays.append((time.perf_counter() - start) * 1000)
        sizes.append(wire.response_bytes)
        row_updates.append(row_delta_bytes(previous, current))
        previous = current
    return {
        "samples": count,
        "median_ms": round(statistics.median(delays), 1),
        "max_ms": round(max(delays), 1),
        "median_snapshot_bytes": int(statistics.median(sizes)),
        "median_estimated_row_delta_bytes": int(statistics.median(row_updates)),
    }


def row_delta_bytes(previous, current):
    """Estimate a JSON delta by encoding replacement rows and current metadata."""
    columns = current["size"]["columns"]
    source = current["cells"]
    old = previous["cells"]
    rows = {
        index // columns: source[index:index + columns]
        for index in range(0, len(source), columns)
        if source[index:index + columns] != old[index:index + columns]
    }
    metadata = {key: value for key, value in current.items() if key != "cells"}
    frame = {"result": "row_delta", "value": {
        **metadata, "base_revision": previous["revision"], "rows": rows,
    }}
    return 4 + len(json.dumps(frame, separators=(",", ":"), ensure_ascii=False).encode())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--sessions", default=32, type=int, help="background sessions (1–48)")
    options = parser.parse_args()
    if not 1 <= options.sessions <= 48:
        parser.error("--sessions must be between 1 and 48")

    with tempfile.TemporaryDirectory(prefix="tuty-load-", dir="/tmp") as directory:
        root = Path(directory)
        root.chmod(0o700)
        path = root / "control.sock"
        server = AppProcess(path)
        wire = None
        stalled = None
        try:
            until(path.exists)
            wire = Wire(path)
            foreground = create(wire, "/bin/sh", [])
            wire.request("attach", {"id": foreground})
            baseline = measure_input(wire, foreground, "BASELINE")
            wire.request("detach")
            wire.request("terminate", {"id": foreground})
            foreground = create(wire, "/bin/sh", [])
            wire.request("attach", {"id": foreground})
            gate = root / "start"
            output = (
                "from pathlib import Path; import sys,time\n"
                "gate=Path(sys.argv[1])\n"
                "while not gate.exists(): time.sleep(0.01)\n"
                "for i in range(100):\n"
                " print(('background line ' + str(i) + ' ' + '.' * 64 + '\\n') * 128, end='', flush=True)\n"
                " time.sleep(0.025)\n"
            )
            background = {
                create(wire, "/usr/bin/python3", ["-c", output, str(gate)])
                for _ in range(options.sessions)
            }
            # A subscriber on one background PTY stops consuming its viewport.
            stalled = Wire(path)
            stalled.socket.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 4096)
            target = min(background)
            stalled.request("attach", {"id": target})
            request = json.dumps({"operation": "screen", "arguments": {
                "id": target, "revision": None, "scroll_offset": 0,
            }}).encode()
            stalled.socket.sendall(struct.pack("!I", len(request)) + request)
            start = time.perf_counter()
            gate.touch()
            loaded = measure_input(wire, foreground, "LOADED")
            rows = subprocess.check_output(
                ["ps", "-axo", "ppid=,%cpu=,rss=,command="], text=True,
            ).splitlines()
            helpers = [row.strip().split(None, 3) for row in rows
                       if row.strip().split(None, 3)[0] == str(server.pid)]
            helpers = [row for row in helpers if len(row) == 4 and str(BIN / "tuty-session") in row[3]]
            process = subprocess.check_output(
                ["ps", "-p", str(server.pid), "-o", "%cpu=,rss="], text=True,
            ).split()
            def completed():
                sessions = wire.request("list")["value"]
                exited = [item["status"] for item in sessions if item["id"] in background]
                return len(exited) == len(background) and all(
                    status["state"] == "exited" and status["code"] == 0 for status in exited
                )

            until(completed, timeout=30)
            completion_seconds = round(time.perf_counter() - start, 2)
            scrolling = measure_input(wire, foreground, "SCROLLING")
            print(json.dumps({
                "background_sessions": len(background),
                "non_reading_subscribers": 1,
                "background_lines_per_session": 12_800,
                "background_completed_seconds": completion_seconds,
                "foreground_only": baseline,
                "under_load": loaded,
                "after_viewport_fills": scrolling,
                "app_cpu_percent_sample": float(process[0]),
                "app_rss_kib_sample": int(process[1]),
                "helper_processes_sample": len(helpers),
                "helper_cpu_percent_sample_sum": sum(float(row[1]) for row in helpers),
                "helper_rss_kib_sample_sum": sum(int(row[2]) for row in helpers),
            }, indent=2))
        finally:
            if stalled:
                stalled.close()
            if wire:
                wire.close()
            server.terminate()
            server.wait(timeout=10)


if __name__ == "__main__":
    main()
