#!/usr/bin/env python3
"""Check New Terminal Tab disclosure, scrolling and shell focus in a hidden window."""
import os
from pathlib import Path
import subprocess
import tempfile

from interaction_smoke import UI
from smoke import AppProcess, BIN, Wire, until


def main():
    root = Path(tempfile.mkdtemp(prefix="tuty-new-tab-", dir="/tmp"))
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

        def project(name):
            path = root / name
            path.mkdir()
            ws = layout("create_workspace", root=str(path))["tree"]["active"]
            surface = wire.request("launch", dict(
                workspace=ws, placement=dict(placement="tab"), program="/bin/sh", args=[]
            ))["value"]["surface"]
            layout("set_workspace_collapsed", workspace=ws, collapsed=True)
            return ws, surface

        def workspace(ws):
            return next(w for w in tree()["tree"]["workspaces"] if w["id"] == ws)

        target, original = project("Destination")
        other, home = project("Other")
        ui = UI(root, None)
        until(lambda: ui.ready(home))
        ui.command("resize 700 335")
        layout("focus", surface=original)
        until(lambda: ui.ready(original))
        assert not ui.by_id("tab-" + workspace(target)["active_tab"])
        layout("focus", surface=home)
        until(lambda: ui.ready(home))

        def add(kind):
            before = workspace(target)
            assert before["collapsed"] and workspace(other)["collapsed"]
            until(lambda: not ui.by_id("tab-" + before["active_tab"]))
            if kind == "shortcut":
                ui.command("key cmd-t")
            elif kind == "menu":
                ui.click("new-tab")
                ui.choose("New Terminal Tab")
            else:
                ui.command("move id:workspace-" + target)
                ui.frame()
                ui.click("new-tab-" + target)
            until(lambda: workspace(target)["active_tab"] != before["active_tab"])
            after = workspace(target)
            assert len(after["tabs"]) == len(before["tabs"]) + 1
            tab = after["tabs"][-1]
            assert tab["id"] == after["active_tab"] and tree()["tree"]["active"] == target
            surface = tab["focus"]
            session = next(s["session"] for s in tree()["surfaces"] if s["id"] == surface)
            ui.check_input(surface, session, kind)
            ui.shot(kind)
            assert after["collapsed"] is False, (kind, "shell focused but project still collapsed")
            assert workspace(other)["collapsed"]
            until(lambda: any(e["visible"] and e["selected"] for e in ui.by_id("tab-" + tab["id"])))

        add("inactive")
        for kind in ("active", "menu", "shortcut"):
            layout("set_workspace_collapsed", workspace=target, collapsed=True)
            if kind == "shortcut":
                previous = workspace(target)["active_tab"]
                for _ in range(10):
                    subprocess.run([BIN / "tuty", "--socket", control, "session", "new",
                                    "--workspace", target, "--no-select"], check=True,
                                   timeout=8, stdout=subprocess.DEVNULL)
                assert workspace(target)["active_tab"] == previous
            add(kind)
        print("New terminal tab disclosure, selection, scroll and input passed")
    finally:
        if ui:
            ui.disconnect()
        if wire:
            wire.close()
        app.terminate()


if __name__ == "__main__":
    main()
