#!/usr/bin/env python3
"""Exercise pane search and agent navigation in a hidden, isolated window."""
import os
from pathlib import Path
import subprocess
import tempfile

from interaction_smoke import UI
from smoke import AppProcess, BIN, Wire, until


def main():
    root = Path(tempfile.mkdtemp(prefix="tuty-navigation-", dir="/tmp"))
    print(root, flush=True)
    control = root / "control.sock"
    app = AppProcess(control, env=dict(os.environ, SHELL="/bin/sh"))
    wire = ui = None
    try:
        wire = Wire(control)

        def layout(action, **args):
            return wire.request("layout", dict(action=action, **args))["value"]

        def project(name):
            path = root / name
            path.mkdir()
            return layout("create_workspace", root=str(path))["tree"]["active"]

        def launch(workspace, **placement):
            return wire.request("launch", dict(
                workspace=workspace, name="Shell", placement=placement,
                program="/bin/sh", args=[],
            ))["value"]["surface"]

        def tree():
            return wire.request("tree", {"revision": None})["value"]

        orchard = project("Orchard")
        juniper = project("Juniper")
        left = launch(orchard, placement="tab")
        tab = tree()["tree"]["workspaces"][0]["tabs"][0]["id"]
        right = launch(orchard, placement="right", tab=tab)
        home = launch(juniper, placement="tab")
        sessions = {s["id"]: s["session"] for s in tree()["surfaces"]}

        def cli(surface, *args):
            subprocess.run([BIN / "tuty", "--socket", control, "session", *args,
                            "--id", sessions[surface]], check=True, timeout=5)

        def status(surface, state):
            cli(surface, "agent-status", state)

        layout("rename_tab", tab=tab, name="Release")
        layout("focus", surface=left)
        layout("toggle_split", tab=tab)
        layout("set_workspace_collapsed", workspace=orchard, collapsed=True)
        layout("focus", surface=home)
        cli(left, "type", r"printf '\033]0;Compiler\007'", "--enter")
        cli(right, "type", r"mkdir -p blueprints && cd blueprints && printf '\033]0;Verifier\007'", "--enter")
        status(left, "failed")
        status(right, "waiting")
        ui = UI(root, None)
        until(lambda: ui.ready(home))

        def summary():
            return [e["label"] for e in ui.by_id("notifications-" + orchard)]

        until(lambda: summary() == ["1 waiting · 1 failed"])

        def check_stationary_hint(state, expected):
            ui.hover("notifications-" + orchard, summary()[0])
            status(left, state)
            until(lambda: summary() == [expected])
            for step in ("frame 3", "wait 650"):
                ui.command(step)
                shown = [e["label"] for e in ui.by_id("hint-content")]
                assert not shown or shown == [expected], (shown, expected)
            ui.command("move 500 350")
            until(lambda: not ui.by_id("hint-content"))

        check_stationary_hint("waiting", "2 waiting")
        check_stationary_hint("idle", "1 waiting")
        ui.hover("notifications-" + orchard, "1 waiting")
        ui.shot("updated-summary")
        ui.command("move 500 350")
        status(left, "failed")
        until(lambda: summary() == ["1 waiting · 1 failed"])

        def waiting_mode(mode):
            ui.command("key cmd-,")
            until(lambda: ui.by_id("Agents"))
            ui.click("Agents")
            ui.click('"section-Status colors"')
            ui.click("agent-1-" + mode)
            ui.escape()
            until(lambda: ui.ready(home))

        waiting_mode("Hidden")
        until(lambda: summary() == ["1 failed"])
        ui.shot("hidden-indicator")
        waiting_mode("Colored")
        until(lambda: summary() == ["1 waiting · 1 failed"])
        wire.request("activity", dict(id=sessions[right], update=dict(kind="notification", text="Review")))
        ui.frame()
        assert summary() == ["1 waiting · 1 failed"]
        ui.shot("collapsed")

        def search(text):
            ui.command("key cmd-shift-p")
            until(lambda: ui.by_id("command-palette"))
            if text:
                ui.command("type " + text)
            ui.frame()

        def labels():
            return [e["label"] for e in ui.find("role:listboxoption")]

        def accept(surface):
            ui.command("key enter")
            until(lambda: ui.ready(surface))

        command = "Go to Next Waiting Agent"
        search(command)
        assert labels() == [command]
        assert tree()["tree"]["active"] == juniper
        ui.shot("waiting")
        status(right, "idle")
        until(lambda: not labels())
        ui.command("key enter")
        assert tree()["tree"]["active"] == juniper
        ui.escape()
        until(lambda: ui.ready(home))
        status(right, "waiting")
        until(lambda: summary() == ["1 waiting · 1 failed"])
        search(command)
        accept(right)
        search("")
        assert "Verifier" not in labels() and "Compiler" not in labels()
        ui.escape()
        status(home, "waiting")
        until(lambda: any("Waiting" in e["label"] for e in ui.by_id("agent-" + home)))
        search(command)
        accept(home)
        search("")
        assert labels()[0] == command
        ui.escape()
        search("Compiler")
        assert labels() == ["Compiler"]
        ui.shot("left")
        accept(left)
        until(lambda: any(s["id"] == right and Path(s["directory"]).name == "blueprints"
                          for s in tree()["surfaces"]), timeout=15)
        search("blueprints")
        until(lambda: labels() == ["Verifier"])
        ui.shot("directory")
        accept(right)
        search("Verifier")
        assert labels() == ["Verifier"]
        ui.escape()
        until(lambda: ui.ready(right))
        ui.check_input(right, sessions[right], "right-session")
        def focused_terminal():
            return any(e["focused"] and e["label"] == "Terminal ready" for e in ui.by_id("terminal"))

        def recipient(name):
            path = root / name
            ui.type(f'printf %s "$TUTY_SESSION_ID" > {path}')
            return until(lambda: path.read_text() if path.exists() else None)

        def open_scratch(name):
            ui.command("key cmd-j")
            until(lambda: ui.by_id("scratch-terminal") and focused_terminal())
            return recipient(name)

        # Leave Scratch open in the destination workspace before jumping back.
        scratch = open_scratch("before-jump")
        assert scratch not in sessions.values()
        status(right, "waiting")
        for query, pane, name in [(command, right, "next-agent"), ("Compiler", left, "pane-search")]:
            layout("focus", surface=home)
            until(lambda: ui.ready(home))
            search(query)
            assert labels() == [query]
            ui.command("key enter")
            until(lambda: tree()["tree"]["active"] == orchard and focused_terminal()
                  and not ui.by_id("switching-terminal"))
            ui.shot(name)
            actual = recipient(name)
            assert actual == sessions[pane], (query, actual, sessions[pane])
            assert not ui.by_id("scratch-terminal")
            until(lambda: ui.ready(pane))
            assert open_scratch("after-" + name) == scratch
        ui.click("hide-scratch")
        until(lambda: ui.ready(left))
        layout("focus", surface=right)
        until(lambda: ui.ready(right))
        # OSC titles on hidden Codex panes use the sidebar's filtered title.
        cli(left, "type", r"printf '\033]7501;state=idle:app=codex\007\033]0;⠋ Verifier\007'", "--enter")
        search("Verifier")
        until(lambda: labels() == ["Verifier", "Verifier"])
        ui.shot("same-title")
        ui.escape()
        until(lambda: ui.ready(right))
        print("Pane navigation passed")
    finally:
        if ui:
            ui.disconnect()
        if wire:
            wire.close()
        app.terminate()


if __name__ == "__main__":
    main()
