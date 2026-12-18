#!/usr/bin/env python3
"""Exercise the native workspace window with real shells and a private server."""
import json
from pathlib import Path
import shlex
import subprocess
import tempfile

from smoke import BIN, Wire, Window, until


def main():
    root = Path(tempfile.mkdtemp(prefix="tuty-workspace-", dir="/tmp"))
    root.chmod(0o700)
    print(f"Workspace artifacts: {root}", flush=True)
    server = subprocess.Popen([BIN / "tuty-server", "--socket", root / "control.sock"])
    wire = window = None
    try:
        until((root / "control.sock").exists)
        wire = Wire(root / "control.sock")

        def tree():
            return wire.request("tree", {"revision": None})["value"]

        def layout(action, **arguments):
            return wire.request("layout", {"action": action, **arguments})["value"]

        def project(name):
            path = root / name
            path.mkdir()
            return layout("create_workspace", root=str(path))["tree"]["active"]

        def launch(workspace):
            return wire.request("launch", dict(
                workspace=workspace, placement={"placement": "tab"},
                name="Build", program="/bin/sh", args=[],
            ))["value"]

        def workspace(id):
            return next(item for item in tree()["tree"]["workspaces"] if item["id"] == id)

        a, b = project("Alpha"), project("Beta")
        first, second = launch(a), launch(b)
        surface = first["surface"]
        session, pid = first["session"]["id"], first["session"]["pid"]
        tab_a, tab_b = workspace(a)["active_tab"], workspace(b)["active_tab"]
        layout("activate_workspace", workspace=a)
        window = Window(root, None)
        checked = []

        def shown(id):
            return window.command(f"find id:{id}")["elements"]

        def pane(id):
            return window.command(f"find id:connection-status within=pane-{id}")["elements"]

        def palette():
            return window.command("find role:textinput within=command-palette")["elements"]

        def mark(name, context, expected_session):
            id = next(item["id"] for item in tree()["surfaces"] if item["session"] == expected_session)
            until(lambda: any(element["value"] not in ("Disconnected", "Connected") for element in pane(id))
                  and not shown("switching-terminal"))
            path = root / name
            window.type('printf "%s\\n%s\\n" "$PWD" "$TUTY_SESSION_ID" > ' + shlex.quote(str(path)))
            text = until(lambda: path.read_text() if path.exists() else None)
            pwd, observed = text.splitlines()
            assert Path(pwd).resolve() == (root / context).resolve()
            assert observed == expected_session, (name, observed, expected_session)

        until(lambda: pane(surface))
        mark("main-start", "Alpha", session)
        window.command("key cmd-d")
        split = until(lambda: next((tab for tab in workspace(a)["tabs"] if tab["right"]), None))
        right = until(lambda: pane(split["right"]) if not shown("switching-terminal") else None)[0]["bounds"]
        window.command(f"drag {right['x'] - 15} 350 to 735 350 duration=320")
        resized = until(lambda: next(
            (tab["ratio"] for tab in workspace(a)["tabs"] if tab["id"] == tab_a and tab["ratio"] != 500),
            None,
        ))
        checked.append("mouse split resize")

        window.command("key cmd-shift-p")
        until(lambda: palette())
        window.command("type Build")
        window.command("key down enter")
        until(lambda: tree()["tree"]["active"] == b and workspace(b)["active_tab"] == tab_b)
        mark("duplicate-beta", "Beta", second["session"]["id"])
        checked.append("keyboard selection between duplicate tab names")

        # Return, move the original surface to the overlay, and cancel a palette
        # search from there. The next shell command must reach the same surface.
        layout("focus", surface=surface)
        until(lambda: pane(surface))
        def dispatch(title, action):
            window.command("key cmd-shift-p")
            until(lambda: palette())
            window.command("type " + title)
            window.command("key enter")
            until(action)
        dispatch("Move terminal to overlay", lambda: workspace(a)["overlay_visible"])
        until(lambda: shown("hide-overlay"))
        window.command("key cmd-shift-p")
        window.command("type SHOULD_NOT_REACH_THE_SHELL")
        window.command("key escape")
        mark("overlay-continued", "Alpha", session)
        assert workspace(a)["overlay"][0]["focus"] == surface
        window.command("screenshot " + str(root / "overlay.png"))
        checked.append("overlay move and canceled palette preserves terminal focus")

        dispatch("Move terminal to right pane", lambda: (
            not workspace(a)["overlay_visible"] and workspace(a)["tabs"][0]["right"] == surface
        ))
        until(lambda: pane(surface))
        mark("right-pane", "Alpha", session)
        window.command("screenshot " + str(root / "split.png"))
        window.close(force=True)
        window = Window(root, None)
        until(lambda: pane(surface))
        mark("reopened-window", "Alpha", session)
        live = next(item for item in wire.request("list")["value"] if item["id"] == session)
        assert live["pid"] == pid
        checked.append("window restart preserves pane focus and shell PID")
        print(json.dumps({"passed": True, "artifacts": str(root), "split_ratio": resized,
                          "session": session, "same_pid": pid, "checks": checked}, indent=2))
    except Exception:
        if window is not None and window.process.poll() is None:
            window.command("screenshot " + str(root / "failed.png"))
        raise
    finally:
        if window is not None:
            window.close(force=True)
        if wire is not None:
            wire.close()
        if server.poll() is None:
            server.terminate()
            server.wait(timeout=8)


if __name__ == "__main__":
    main()
