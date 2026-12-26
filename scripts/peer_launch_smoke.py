#!/usr/bin/env python3
"""Exercise peer placement and mail routing without windows or agent clients."""
import json
from pathlib import Path
import subprocess
import tempfile

from smoke import AppProcess, BIN


def check(root):
    socket = root / "control.sock"
    env = dict(HOME=str(root), PATH="/usr/bin:/bin", SHELL="/bin/sh", TUTY_SOCKET=str(socket))

    def cli(*args, fail=False):
        result = subprocess.run([BIN / "tuty", "--json", *args], env=env, cwd=root,
                                capture_output=True, timeout=8)
        if fail:
            assert result.returncode and b"already has two panes" in result.stderr
            return
        result.check_returncode()
        return json.loads(result.stdout) if result.stdout else None

    def selection():
        tree = cli("tree")["tree"]
        selected = {}
        for project in tree["workspaces"]:
            tab = next(t for t in project["tabs"] if t["id"] == project["active_tab"])
            selected[project["id"]] = (tab["id"], tab["focus"])
        return tree["active"], selected

    def split(left):
        before = selection()
        cursor = cli("events", "--once")["cursor"]
        right = cli("session", "split", "launch", "--target", left, "--", "/bin/cat")
        assert selection() == before, "peer launch changed selection"
        assert not cli("events", "--once", "--after", str(cursor),
                       "--kind", "session.selected,pane.focused")["events"]
        layout = cli("tree")
        surface = next(s["id"] for s in layout["surfaces"] if s["session"] == left)
        tab = next(t for p in layout["tree"]["workspaces"] for t in p["tabs"] if t["left"] == surface)
        assert tab["focus"] == surface and tab["right"] == right["surface"]
        return right["session"]["id"]

    app = AppProcess(socket, env=env, cwd=root)
    try:
        project = cli("workspace", "create", str(root))
        caller = cli("session", "new", "--workspace", project, "--", "/bin/cat")["session"]["id"]
        env["TUTY_SESSION_ID"] = caller
        split(caller)
        cli("session", "focus", "right", "--target", caller)
        for cross_project in (False, True):
            before = selection()
            left = cli("session", "new", "--after", caller, "--no-select", "--", "/bin/cat")["session"]["id"]
            assert selection() == before
            if cross_project:
                destination = root / "other"
                destination.mkdir()
                workspace = cli("workspace", "create", str(destination))
                cli("session", "new", "--workspace", workspace, "--", "/bin/cat")
                assert selection()[0] == workspace
            right = split(left)
            before = selection()
            cli("session", "split", "launch", "--target", left, "--", "/bin/cat", fail=True)
            assert selection() == before
            sent = cli("msg", "send", "--as", left, "--to", right, "test")
            assert sent["queued"] == [right] and not sent["rejected"]
            message, = cli("msg", "read", "--as", right)["messages"]
            assert (message["id"], message["from"], message["to"]) == (sent["id"], left, right)
    finally:
        app.terminate()


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(dir="/tmp") as directory:
        check(Path(directory).resolve())
    print("Peer launch and mail passed")
