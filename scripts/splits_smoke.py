#!/usr/bin/env python3
"""Exercise split controls in a hidden window with disposable shell sessions."""
import os
from pathlib import Path
import tempfile

from interaction_smoke import UI
from smoke import AppProcess, Wire, until


def main():
    root = Path(tempfile.mkdtemp(prefix="tuty-splits-", dir="/tmp"))
    print(f"Split artifacts: {root}", flush=True)
    server = AppProcess(root / "control.sock", env=dict(os.environ, SHELL="/bin/sh"))
    wire = ui = None
    try:
        wire = Wire(root / "control.sock")
        project = wire.request("layout", dict(action="create_workspace", root=str(root)))["value"]["tree"]["active"]
        start = wire.request("launch", dict(workspace=project, placement=dict(placement="tab"),
                                            name="Build", program="/bin/sh", args=[]))["value"]
        first = start["surface"]
        original = start["session"]["id"]

        def tree():
            return wire.request("tree", dict(revision=None))["value"]

        def tab():
            return tree()["tree"]["workspaces"][0]["tabs"][0]

        def session(surface):
            return next(s["session"] for s in tree()["surfaces"] if s["id"] == surface)

        def state(session_id):
            return next(s["status"]["state"] for s in wire.request("list")["value"] if s["id"] == session_id)

        def palette(label):
            ui.command("key cmd-shift-p")
            until(lambda: ui.find("role:textinput within=command-palette"))
            ui.command("type delay=2 " + label)
            until(lambda: any(label in row["label"] for row in ui.find("role:listboxoption within=command-palette")))
            ui.shot("palette-" + label.lower().replace(" ", "-"))
            ui.command("key enter")
            until(lambda: not ui.by_id("command-palette"))

        def plus(expected):
            ui.click("new-tab")
            until(lambda: expected in ui.menu())
            choices = {"Split Right", "Split Down", "Hide Split", "Show Split"} & ui.menu().keys()
            assert choices == ({"Split Right", "Split Down"} if expected.startswith("Split ") else {expected}), choices
            ui.shot(expected.lower().replace(" ", "-"))
            ui.choose(expected)

        def check_focus(surface, destination):
            until(lambda: ui.ready(surface) and ui.by_id("switch-pane")[0]["label"] == "Switch to " + destination + " Pane")
            ui.shot("switch-to-" + destination.lower())

        ui = UI(root, None)
        until(lambda: ui.ready(first))
        assert ui.by_id("split-right") and ui.by_id("split-down")
        plus("Split Down")
        second = until(lambda: tab()["right"])
        check_focus(second, "Top")
        peer = session(second)
        assert tab()["split_axis"] == "horizontal"
        bounds = ui.find("id:terminal within=pane-" + second)[0]["bounds"]
        ui.command(f"click {round(bounds['x'] + 50)} {round(bounds['y'] + 50)} right")
        until(lambda: "Switch to Top Pane" in ui.menu())
        assert "Move Terminal to Top Pane" in ui.menu() and "Move Terminal to Left Pane" not in ui.menu()
        ui.shot("pane-menu")
        ui.escape()
        until(lambda: ui.ready(second))
        ui.click("switch-pane")
        check_focus(first, "Bottom")
        ui.command("key cmd-alt-down")
        check_focus(second, "Top")
        plus("Hide Split")
        until(lambda: tab()["split_hidden"] and not ui.by_id("split-divider"))
        ui.command("key cmd-alt-up")
        check_focus(first, "Bottom")
        assert tab()["split_hidden"]
        palette("Arrange Panes Side by Side")
        check_focus(first, "Right")
        assert tab()["split_hidden"] and not ui.by_id("split-divider")
        plus("Show Split")
        until(lambda: ui.by_id("split-divider"))
        ui.command("key cmd-alt-right")
        check_focus(second, "Left")
        ui.command("key cmd-alt-left")
        check_focus(first, "Right")
        ui.command("key cmd-alt-right")
        check_focus(second, "Left")
        ui.command("key cmd-shift-enter")
        until(lambda: not ui.by_id("split-divider"))
        palette("Stack Panes")
        until(lambda: tab()["split_axis"] == "horizontal")
        assert not ui.by_id("split-divider")
        palette("Show Split")
        until(lambda: ui.by_id("split-divider"))
        check_focus(second, "Top")
        assert session(first) == original and session(second) == peer
        palette("Move terminal to top pane")
        until(lambda: tab()["left"] == second)
        check_focus(second, "Bottom")
        palette("Move terminal to bottom pane")
        until(lambda: tab()["left"] == first)
        check_focus(second, "Top")
        for session_id in (original, peer):
            wire.request("activity", dict(id=session_id, update=dict(kind="notification", text="Ready")))
        until(lambda: ui.by_id("activity-" + first) and ui.by_id("activity-" + second))
        ui.click("tab-" + tab()["id"], "right")
        until(lambda: "Dismiss Top Notification" in ui.menu())
        assert "Dismiss Bottom Notification" in ui.menu()
        ui.shot("notifications")
        ui.choose("Dismiss Top Notification")
        until(lambda: not ui.by_id("activity-" + first) and ui.by_id("activity-" + second))

        ui.type("sh -c 'touch busy; exec sleep 45'")
        until((root / "busy").exists)
        for key, name in [("cmd-alt-w", "tab"), ("cmd-w", "pane")]:
            ui.command("key " + key)
            until(lambda: ui.by_id("confirm-close"))
            ui.shot("confirm-" + name)
            if name == "tab":
                ui.escape()
                until(lambda: ui.ready(second))
                assert state(original) == state(peer) == "running"
        ui.click("confirm-close")
        until(lambda: ui.ready(first) and state(peer) == "exited")
        assert state(original) == "running" and tab()["right"] is None
        ui.check_input(first, original, "survivor")
        ui.command("key cmd-d")
        right = until(lambda: tab()["right"])
        check_focus(right, "Left")
        for hidden in (True, False):
            ui.command("key cmd-d")
            until(lambda: tab()["split_hidden"] == hidden and bool(ui.by_id("split-divider")) != hidden)
            until(lambda: ui.ready(right))
        assert tab()["right"] == right and session(first) == original
        print("Split axes, commands, focus, visibility, notification and busy close checks passed.")
    finally:
        if ui:
            ui.disconnect()
        if wire:
            wire.close()
        server.terminate()


if __name__ == "__main__":
    main()
