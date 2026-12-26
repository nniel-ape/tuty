#!/usr/bin/env python3
"""Exercise sidebar selection, busy cancellation and live Undo in a hidden window."""
import os
from pathlib import Path
import subprocess
import tempfile

from interaction_smoke import UI
from smoke import AppProcess, BIN, Wire, until


def main():
    root = Path(tempfile.mkdtemp(prefix="tuty-multiselect-", dir="/tmp"))
    print(root, flush=True)
    control = root / "control.sock"
    app = AppProcess(control, env=dict(os.environ, SHELL="/bin/sh"))
    wire = ui = None
    try:
        wire = Wire(control)

        def layout(action, **args):
            return wire.request("layout", dict(action=action, **args))["value"]

        def tree():
            return wire.request("tree", {"revision": None})["value"]

        def project(name, collapsed=False):
            path = root / name
            path.mkdir()
            ws = layout("create_workspace", root=str(path))["tree"]["active"]
            layout("set_workspace_collapsed", workspace=ws, collapsed=collapsed)
            return ws

        def launch(ws, name, split=None):
            placement = {"placement": "right", "tab": split} if split else {"placement": "tab"}
            info = wire.request("launch", dict(workspace=ws, placement=placement,
                                name=name, program="/bin/sh", args=[]))["value"]
            tab = next(t["id"] for w in tree()["tree"]["workspaces"] for t in w["tabs"]
                       if info["surface"] in (t["left"], t["right"]))
            return tab, info["surface"], info["session"]["id"]

        def send(session, command):
            subprocess.run([BIN / "tuty", "--socket", control, "session", "type",
                            command, "--id", session, "--enter"], check=True, timeout=5)

        first = project("First")
        split, left, one = launch(first, "Left")
        _, right, two = launch(first, "Right", split)
        layout("use_terminal_title", tab=split)
        send(one, r"printf '\033]0;Build\007'")
        send(two, r"printf '\033]0;Tests\007'")
        hidden = project("Hidden", True)
        skip, _, _ = launch(hidden, "Skip")
        last = project("Last")
        end, peer, three = launch(last, "Peer")
        base, active, original = launch(last, "Base")
        ui = UI(root, None)
        until(lambda: ui.ready(active) and ui.by_id("pane-title-" + left))
        assert not ui.by_id("tab-" + skip)

        def check_menu(tab, label):
            ui.click("tab-" + tab, "right")
            until(lambda: ui.menu())
            assert label in ui.menu(), ui.menu().keys()
            ui.escape()
            until(lambda: not ui.menu())

        def pids():
            return {s["id"]: s["pid"] for s in wire.request("list")["value"]
                    if s["status"]["state"] == "running"}

        before = pids()
        # Read through a marker so an accidental key or pointer sequence is visible.
        ui.type(f"stty raw -echo; touch {root}/ready; dd bs=1 count=2 > {root}/keys 2>/dev/null; stty sane")
        until(lambda: (root / "ready").exists())
        ui.click("agent-" + left, "mods=cmd")
        ui.click("tab-" + end, "mods=cmd")
        check_menu(split, "Close 2 Tabs")
        ui.click("agent-" + right, "mods=cmd")
        check_menu(end, "Close Tab")
        ui.click("agent-" + left, "mods=cmd")
        until(lambda: ui.ready(active))
        ui.escape()
        ui.command("key x")
        until(lambda: (root / "keys").exists() and (root / "keys").stat().st_size == 2)
        assert (root / "keys").read_bytes() == b"\x1bx"
        check_menu(end, "Close Tab")
        ui.click("tab-" + base)
        until(lambda: ui.ready(active))
        ui.click("tab-" + split, "mods=cmd,shift")
        check_menu(end, "Close 3 Tabs")
        ui.click("tab-" + base)
        until(lambda: ui.ready(active))
        check_menu(end, "Close Tab")
        ui.click("pane-title-" + left, "mods=cmd")
        ui.click("tab-" + end, "mods=cmd,shift")
        ui.frame()
        assert ui.ready(active)
        start = ui.by_id("tab-" + end)[0]["bounds"]
        dest = ui.by_id("tab-" + base)[0]["bounds"]
        x = round(start["x"] + start["width"] / 2)
        y = round(start["y"] + start["height"] / 2)
        drop = round(dest["y"] + dest["height"] * 0.75)
        ui.command(f"down {x} {y}")
        ui.command(f"move {x + 12} {y}")
        ui.command(f"move {x} {drop}")
        ui.command(f"up {x} {drop}")
        until(lambda: ui.by_id("tab-" + end)[0]["bounds"]["y"] >
              ui.by_id("tab-" + base)[0]["bounds"]["y"])
        ui.shot("selection")
        ui.click("tab-" + split, "right")
        until(lambda: ui.menu())
        assert "Close 2 Tabs" in ui.menu(), ui.menu().keys()
        ui.shot("menu")
        ui.escape()
        until(lambda: ui.ready(active))
        ui.type(f'echo "$TUTY_SESSION_ID" > {root}/typed')
        until(lambda: (root / "typed").exists() and (root / "typed").read_text().strip() == original)
        ui.click("tab-" + base, "right")
        until(lambda: ui.menu())
        assert "Close Tab" in ui.menu() and "Close 2 Tabs" not in ui.menu()
        ui.escape()
        until(lambda: ui.ready(active))
        send(two, f"touch {root}/busy && sleep 45")
        until(lambda: (root / "busy").exists())
        ui.click("tab-" + end, "right")
        ui.choose("Close 2 Tabs")
        until(lambda: ui.by_id("cancel-close"))
        ui.shot("busy")
        ui.click("cancel-close")
        until(lambda: ui.ready(active))
        assert not tree().get("undoable_close") and ui.by_id("tab-" + split)
        ui.click("tab-" + end, "right")
        ui.choose("Close 2 Tabs")
        until(lambda: ui.by_id("confirm-close"))
        layout("set_workspace_collapsed", workspace=first, collapsed=True)
        until(lambda: not ui.by_id("tab-" + split))
        ui.click("confirm-close")
        until(lambda: ui.ready(active))
        assert before == pids() and not tree().get("undoable_close")
        layout("set_workspace_collapsed", workspace=first, collapsed=False)
        until(lambda: ui.by_id("tab-" + split))
        check_menu(end, "Close Tab")
        ui.click("tab-" + split, "mods=cmd")
        ui.click("tab-" + end, "right")
        ui.choose("Close 2 Tabs")
        until(lambda: ui.by_id("confirm-close"))
        ui.click("confirm-close")
        undo = until(lambda: tree().get("undoable_close"))
        until(lambda: ui.by_id("undo-close-" + undo))
        assert not ui.by_id("tab-" + split) and not ui.by_id("tab-" + end)
        ui.shot("undo")
        ui.click("undo-close-" + undo)
        until(lambda: ui.by_id("tab-" + split) and ui.by_id("tab-" + end))
        restored = {s["id"]: s["session"] for s in tree()["surfaces"]}
        assert (restored[left], restored[right], restored[peer]) == (one, two, three)
        assert before == pids()
        # A restored tree can look correct while the driver still delivers
        # input to the tab that was active during Undo.
        ui.click("tab-" + end)
        ui.check_input(peer, three, "restored-peer")
        ui.click("agent-" + left)
        ui.check_input(left, one, "restored-split")
        ui.click("tab-" + base)
        ui.check_input(active, original, "returned-base")
        ui.click("tab-" + split, "mods=cmd")
        ui.click("tab-" + end, "mods=cmd")
        check_menu(end, "Close 2 Tabs")
        ui.command("move id:tab-" + end)
        ui.frame()
        ui.click("close-tab-" + end)
        until(lambda: not ui.by_id("tab-" + end))
        assert ui.by_id("tab-" + split) and not ui.by_id("confirm-close")
        print("Modifiers, raw PTY input, focus, drag, busy cancel, stale selection, split Undo and single X passed.")
    finally:
        if ui:
            ui.disconnect()
        if wire:
            wire.close()
        app.terminate()


if __name__ == "__main__":
    main()
