#!/usr/bin/env python3
"""Verify sidebar fold state across a private hidden workspace restart."""
import json
from pathlib import Path
import subprocess
import tempfile

from smoke import AppProcess, Wire, Window, until


def main():
    root = Path(tempfile.mkdtemp(prefix="tuty-fold-", dir="/tmp"))
    home = root / "home"
    home.mkdir()
    control = root / "control.sock"
    env = {"HOME": str(home), "PATH": "/usr/bin:/bin", "TMPDIR": str(root), "LANG": "en_US.UTF-8"}
    print(f"Workspace fold artifacts: {root}", flush=True)
    app = wire = window = None
    with (root / "app.log").open("w") as log:
        def start():
            return AppProcess(control, env=env, stdout=log, stderr=subprocess.STDOUT)

        def tree():
            return wire.request("tree", {"revision": None})["value"]["tree"]

        def layout(action, **arguments):
            return wire.request("layout", {"action": action, **arguments})["value"]["tree"]

        def project(name):
            path = root / name
            path.mkdir()
            id = layout("create_workspace", root=str(path))["active"]
            wire.request("launch", {
                "workspace": id, "placement": {"placement": "tab"},
                "name": name, "program": "/bin/sh", "args": [],
            })
            return id

        def workspace(id):
            return next(item for item in tree()["workspaces"] if item["id"] == id)

        def folds(snapshot):
            return {item["id"]: item.get("collapsed") for item in snapshot["workspaces"]}

        def shown(id):
            return any(row["visible"] for row in window.command(f"find id:{id}")["elements"])

        def selected(id):
            return any(row.get("selected") for row in window.command(f"find id:{id}")["elements"])

        def tab_shown(id):
            return shown(f"tab-{workspace(id)['active_tab']}")

        def toggle(id):
            window.command(f"click id:expand-{id}")

        try:
            app = start()
            wire = Wire(control)
            initial, visited, collapsed, expanded, inactive = map(
                project, ("Initial", "Visited", "Collapsed", "Expanded", "Inactive"),
            )
            layout("activate_workspace", workspace=initial)
            assert all(value is None for value in folds(tree()).values())
            window = Window(root, None)
            until(lambda: tab_shown(initial))
            assert not tab_shown(inactive)
            before = tree()["revision"]
            layout("activate_workspace", workspace=visited)
            until(lambda: tab_shown(visited))
            assert tab_shown(initial)
            assert tree()["revision"] == before + 2, "selection and first disclosure each save once"
            toggle(collapsed)
            until(lambda: tab_shown(collapsed))
            toggle(collapsed)
            until(lambda: not tab_shown(collapsed))
            toggle(expanded)
            until(lambda: tab_shown(expanded))
            layout("activate_tab", workspace=collapsed, tab=workspace(collapsed)["active_tab"])
            until(lambda: selected(f"workspace-{collapsed}"))
            assert not tab_shown(collapsed)
            before = tree()
            expected = {initial: False, visited: False, collapsed: True, expanded: False, inactive: None}
            assert folds(before) == expected

            window.command("key cmd-q", allow_disconnect=True)
            assert app.wait(timeout=8) == 0
            window.disconnect()
            wire.close()
            window = wire = None
            saved = json.loads((root / "layout.json").read_text())["tree"]
            assert folds(saved) == expected
            assert saved["revision"] == before["revision"]

            app = start()
            wire = Wire(control)
            assert folds(tree()) == expected
            window = Window(root, None)
            until(lambda: tab_shown(visited) and tab_shown(initial) and tab_shown(expanded))
            assert not tab_shown(collapsed) and not tab_shown(inactive)
            assert tree()["active"] == collapsed
            assert tree()["revision"] == before["revision"]
            print("Initial, visited and explicitly expanded rows restored; collapsed and unvisited rows stayed closed.")

            window.command(f"move id:workspace-{inactive}")
            until(lambda: shown(f"new-tab-{inactive}"))
            window.command(f"click id:new-tab-{inactive}")
            until(lambda: tree()["active"] == inactive and tab_shown(inactive))
            assert workspace(inactive)["collapsed"] is False
            assert len(workspace(inactive)["tabs"]) == 2
            toggle(inactive)
            until(lambda: not tab_shown(inactive))
            window.command("key cmd-t")
            until(lambda: tab_shown(inactive) and len(workspace(inactive)["tabs"]) == 3)
            assert workspace(inactive)["collapsed"] is False
            layout("set_sidebar_collapsed", collapsed=True)
            until(lambda: not tab_shown(visited) and tab_shown(inactive))
            layout("set_sidebar_collapsed", collapsed=False)
            until(lambda: all(tab_shown(id) for id in expected))
            assert tree()["active"] == inactive
            print("Project plus, Command-T, tab selection and bulk folding passed.")
        finally:
            if window is not None:
                window.disconnect()
            if wire is not None:
                wire.close()
            if app is not None:
                app.terminate()


if __name__ == "__main__":
    main()
