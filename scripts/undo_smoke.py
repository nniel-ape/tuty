#!/usr/bin/env python3
"""Exercise the live Undo notice in a hidden workspace with a private runtime."""
import json
from pathlib import Path
import subprocess
import tempfile

from smoke import AppProcess, BIN, Window, Wire, until


def main():
    root = Path(tempfile.mkdtemp(prefix="tuty-undo-", dir="/tmp"))
    print(f"Undo artifacts: {root}", flush=True)
    (root / "settings.toml").write_text('[keybindings.commands]\nReopenClosedTab = "cmd-shift-u"\n')
    socket = root / "control.sock"
    app = AppProcess(socket)
    wire = window = None
    try:
        wire = Wire(socket)
        workspace = wire.request("layout", dict(action="create_workspace", root=str(root)))["value"]["tree"]["active"]

        def launch(name):
            return wire.request("launch", dict(workspace=workspace, placement={"placement": "tab"},
                                               name=name, program="/bin/sh", args=[]))["value"]

        def tree():
            return wire.request("tree", {"revision": None})["value"]

        def cli(*args):
            return json.loads(subprocess.check_output([BIN / "tuty", "--socket", socket, "--json", *args], timeout=5))

        def external_close(tab):
            return cli("session", "close", "--target", tab["session"]["id"], "--undoable", "--force")["undoID"]

        def shown(id):
            return window.command(f"find id:{id}")["elements"]

        def focused(tab):
            return any(row["focused"] for row in window.command(
                f"find id:terminal within=pane-{tab['surface']}")["elements"])

        def restored(tab):
            return any(s["id"] == tab["surface"] and s["session"] == tab["session"]["id"]
                       for s in tree()["surfaces"])

        def width():
            return until(lambda: shown("undo-time"))[0]["bounds"]["width"]

        first, second, third = launch("Base"), launch("Build"), launch("Review")
        window = Window(root, None)
        until(lambda: focused(third))
        window.command("key cmd-w")
        until(lambda: focused(second))
        notice = until(lambda: shown("closed-tab-notice"))[0]
        assert "Review" in notice["label"], notice
        undo = tree()["undoable_close"]
        button = until(lambda: shown(f"undo-close-{undo}"))[0]
        assert button["label"].split() == ["Undo", "⇧⌘U"] and not button["focused"], button
        initial = width()
        window.command("screenshot " + str(root / "closed.png"))
        window.type(f'echo "$TUTY_SESSION_ID" > {root}/typed')
        until(lambda: (root / "typed").exists() and (root / "typed").read_text().strip() == second["session"]["id"])
        until(lambda: width() < initial * 0.8)
        newer = external_close(second)
        until(lambda: focused(first) and shown(f"undo-close-{newer}"))
        assert "Build" in shown("closed-tab-notice")[0]["label"]
        window.command("key cmd-shift-u")
        until(lambda: restored(second) and focused(second) and shown(f"undo-close-{undo}"))
        assert width() < initial * 0.8
        window.command("screenshot " + str(root / "previous.png"))
        window.command(f"click id:undo-close-{undo}")
        until(lambda: restored(third) and focused(third) and not shown("closed-tab-notice"))
        print("Custom shortcut, typing, two closes, countdown continuity and pointer undo passed.", flush=True)
        undo = external_close(second)
        until(lambda: shown(f"undo-close-{undo}"))
        cli("session", "undo", "--target", undo)
        until(lambda: restored(second) and not shown("closed-tab-notice"))
        undo = external_close(second)
        until(lambda: shown(f"undo-close-{undo}"))
        until(lambda: not shown("closed-tab-notice"), timeout=12)
        assert not restored(second)
        until(lambda: not tree().get("undoable_close"))
        window.command("screenshot " + str(root / "expired.png"))
        window.command("key cmd-shift-p")
        until(lambda: shown("command-palette"))
        window.command("type Reopen Tab with New Shell")
        until(lambda: any("New Shell" in row["label"] for row in window.command(
            "find role:listboxoption within=command-palette")["elements"]))
        window.command("screenshot " + str(root / "new-shell.png"))
        window.command("key escape")
        until(lambda: not shown("command-palette"))
        window.command("key cmd-shift-u")
        until(lambda: focused(second))
        fresh = next(s["session"] for s in tree()["surfaces"] if s["id"] == second["surface"])
        assert fresh and fresh != second["session"]["id"]
        print("External undo, expiry and explicit new-shell reopen passed.", flush=True)

        tab = tree()["tree"]["workspaces"][0]["active_tab"]
        split = wire.request("launch", dict(workspace=workspace, placement={"placement": "right", "tab": tab},
                                             name="Peer", program="/bin/sh", args=[]))["value"]
        until(lambda: focused(split) and shown("split-divider"))
        window.type(f"touch {root}/ready")
        until((root / "ready").exists)
        window.command("key cmd-w")
        until(lambda: focused(second) and not shown("split-divider"))
        assert not shown("closed-tab-notice") and not tree().get("undoable_close")
        window.command("key cmd-alt-g")
        until(lambda: shown("return-to-workspace"))
        tool = next(s["id"] for s in tree()["surfaces"] if s.get("extension"))
        wire.request("close_terminals", {"confirmed": False, "target": {
            "workspace": workspace, "tab": None, "pane": tool, "bindings": [[tool, None]],
        }})
        until(lambda: focused(second) and not shown("return-to-workspace"))
        assert not shown("closed-tab-notice") and not tree().get("undoable_close")
        print("Closing a pane or extension did not offer Undo.")
    except Exception:
        if window is not None:
            window.command("screenshot " + str(root / "failed.png"))
        raise
    finally:
        if window is not None:
            window.disconnect()
        if wire is not None:
            wire.close()
        app.terminate()


if __name__ == "__main__":
    main()
