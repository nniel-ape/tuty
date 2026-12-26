#!/usr/bin/env python3
"""Exercise terminal find during sustained PTY output with the hidden UI driver."""
from pathlib import Path
import sys
import tempfile
import time

from smoke import AppProcess, Window, Wire, until


def producer():
    for row in range(120):
        print("GoldNeedle" if row % 40 == 0 else "seed", row)
    stop = Path("stop")
    for tick in range(800):
        if stop.exists():
            break
        print("tick", tick, flush=True)
        time.sleep(0.025)
    print("GoldNeedle final", flush=True)
    Path("done").touch()
    Path("answer").write_text(input())


def main():
    root = Path(tempfile.mkdtemp(prefix="tuty-find-", dir="/tmp"))
    print(f"Find artifacts: {root}", flush=True)
    server = AppProcess(root / "control.sock")
    window = wire = None
    try:
        wire = Wire(root / "control.sock")
        workspace = wire.request("layout", dict(
            action="create_workspace", root=str(root),
        ))["value"]["tree"]["active"]
        wire.request("launch", dict(
            workspace=workspace, placement={"placement": "tab"}, name="Busy",
            program=sys.executable, args=["-B", "-u", str(Path(__file__).resolve()), "--producer"],
        ))
        window = Window(root, None)
        command = window.command

        def shown(name):
            return command(f"find id:{name}")["elements"]

        def expect(label):
            until(lambda: any(e["label"] == label for e in shown("terminal-find-count")), timeout=4)

        until(lambda: any(e["label"] == "Terminal ready" for e in shown("terminal")))
        command("key cmd-f")
        until(lambda: shown("match-case"))
        command("type delay=28 GoldNeedle")
        expect("1 / 3")
        command("key enter")
        expect("2 / 3")
        command("key shift-enter")
        expect("1 / 3")
        assert not (root / "done").exists()
        (root / "stop").touch()
        until((root / "done").exists)
        expect("1 / 4")
        until(lambda: shown("scroll-bottom"))
        command("screenshot " + str(root / "history.png"))
        command("key escape")
        window.type("hello")
        until(lambda: (root / "answer").exists() and (root / "answer").read_text() == "hello")
    finally:
        if window:
            window.disconnect()
        if wire:
            wire.close()
        server.terminate()


if __name__ == "__main__":
    if "--producer" in sys.argv:
        producer()
    else:
        main()
