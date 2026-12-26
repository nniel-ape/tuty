#!/usr/bin/env python3
"""Check split titles in a hidden native window with isolated shells."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from interaction_smoke import UI
from smoke import AppProcess, BIN, Wire, until


def main():
    root = Path(tempfile.mkdtemp(prefix="tuty-titles-", dir="/tmp"))
    print(root, flush=True)
    theme = "light" if "--light" in sys.argv else "dark"
    animate = "false" if "--static" in sys.argv else "true"
    (root / "settings.toml").write_text(
        f'[appearance]\ntheme = "{theme}"\n[agents]\nanimate = {animate}\n')
    control = root / "control.sock"
    app = AppProcess(control, env=dict(os.environ, SHELL="/bin/sh"))
    wire = ui = None
    try:
        wire = Wire(control)

        def layout(action, **args):
            return wire.request("layout", dict(action=action, **args))["value"]

        def cli(*args):
            subprocess.run([BIN / "tuty", "--socket", control, "session", *args],
                           check=True, timeout=5)

        project = root / "Orchard"
        project.mkdir()
        workspace = layout("create_workspace", root=str(project))["tree"]["active"]

        def launch(placement, **args):
            return wire.request("launch", dict(
                workspace=workspace, name="Shell", placement=dict(placement=placement, **args),
                program="/bin/sh", args=[],
            ))["value"]["surface"]

        left = launch("tab")
        tab = wire.request("tree", {"revision": None})["value"]["tree"]["workspaces"][0]["tabs"][0]["id"]
        right = launch("right", tab=tab)
        other = launch("tab")

        def tabs():
            return wire.request("tree", {"revision": None})["value"]["tree"]["workspaces"][0]["tabs"]

        sessions = {s["id"]: s["session"] for s in wire.request("tree", {"revision": None})["value"]["surfaces"]}
        layout("use_terminal_title", tab=tab)
        layout("focus", surface=right)
        ui = UI(root, None)
        until(lambda: ui.ready(right))

        def title(surface, text):
            cli("type", rf"printf '\033]0;{text}\007'", "--id", sessions[surface], "--enter")

        def label():
            return ui.by_id("tab-"+tab)[0]["label"]

        def expect(text):
            until(lambda: label() == text and ui.by_id("title-session")[0]["label"] == text)

        def bounds(name):
            return ui.by_id(name)[0]["bounds"]

        def check_pair(a, b, stacked, shot, hidden=False):
            text = a + " │ " + b
            expect(text)
            names = ["pane-title-"+pane for pane in (left, right)]
            geometry = [bounds(name) for name in names]
            first, second = geometry
            if stacked:
                assert first["x"] == second["x"] and first["width"] == second["width"]
                assert first["y"] + first["height"] <= second["y"]
            else:
                assert first["y"] == second["y"] and first["x"] + first["width"] < second["x"]
            row = bounds("tab-"+tab)
            assert second["x"] + second["width"] <= row["x"] + row["width"]
            icon = bounds("agent-"+left)
            toolbar = bounds("title-session")
            for pane, sibling, side in ((left, right, "first"), (right, left, "second")):
                ui.click("agent-"+pane)
                until(lambda: ui.ready(pane))
                cli("agent-status", "waiting", "--id", sessions[sibling])
                until(lambda: "Waiting" in ui.by_id("agent-"+sibling)[0]["label"])
                for index, name in enumerate(names + [None]):
                    layout("focus", surface=other)
                    until(lambda: ui.ready(other))
                    if index == 0:
                        ui.command("move 500 350")
                        ui.shot(f"{shot}-{side}-inactive")
                    if name:
                        ui.click(name)
                    else:
                        # Trailing whitespace, including after a truncated second line.
                        x = round(row["x"] + row["width"] - 2)
                        y = round(second["y"] + second["height"] / 2)
                        ui.command(f"click {x} {y}")
                    until(lambda: ui.ready(pane))
                    state = next(t for t in tabs() if t["id"] == tab)
                    assert state["focus"] == pane and state["split_hidden"] == hidden, state
                    assert bool(ui.by_id("split-divider")) != hidden
                    expect(text)
                    assert [bounds(n) for n in names] == geometry
                    assert bounds("tab-"+tab) == row and bounds("agent-"+left) == icon
                    assert bounds("title-session") == toolbar
                ui.command("move 500 350")
                ui.shot(shot+"-"+side)
                ui.check_input(pane, sessions[pane], f"input-{shot}-{side}")
                cli("agent-status", "idle", "--id", sessions[sibling])
                until(lambda: "Idle" in ui.by_id("agent-"+sibling)[0]["label"])

        title(left, "Build")
        title(right, "Tests")
        check_pair("Build", "Tests", False, "inline")
        ui.command("move 500 350")
        until(lambda: not ui.by_id("hint-content"))
        ui.hover("pane-title-"+left, "Left · Build")
        assert "Right · Tests" in ui.by_id("hint-content")[0]["label"]

        def check_stationary_hint(first, second):
            # A tooltip may dismiss on change, but must never retain old text.
            for command in ("frame 3", "wait 650"):
                ui.command(command)
                shown = [e["label"] for e in ui.by_id("hint-content")]
                assert not shown or (len(shown) == 1 and shown[0].splitlines()[:2] == [first, second]), shown
            ui.command("move 500 350")
            until(lambda: not ui.by_id("hint-content"))
            ui.hover("pane-title-"+left, first)
            assert second in ui.by_id("hint-content")[0]["label"]

        title(right, "Lint")
        expect("Build │ Lint")
        check_stationary_hint("Left · Build", "Right · Lint")
        cli("split", "visibility", "on", "--target", sessions[left], "--axis", "horizontal")
        until(lambda: "Top" in ui.by_id("agent-"+left)[0]["label"])
        check_stationary_hint("Top · Build", "Bottom · Lint")
        cli("split", "visibility", "on", "--target", sessions[left], "--axis", "vertical")
        title(right, "Tests")
        expect("Build │ Tests")
        ui.click("pane-title-"+left, "count=2")
        until(lambda: ui.by_id("rename-field"))
        ui.escape()
        ui.command("drag id:sidebar-divider to 150 280 duration=200")
        check_pair("Build", "Tests", True, "narrow")

        def active_frames(name, second):
            ids = [prefix + pane for prefix in ("agent-", "pane-title-") for pane in (left, right)]
            geometry = [bounds(element) for element in ids]
            for pane, state in ((left, "working"), (right, second)):
                cli("agent-status", state, "--id", sessions[pane])
                until(lambda: state.capitalize() in ui.by_id("agent-"+pane)[0]["label"])
            for index in range(5):
                ui.command("wait 110")
                ui.shot(f"{name}-{index}")
                assert [bounds(element) for element in ids] == geometry
            print(name, geometry, flush=True)
            for pane in (left, right):
                cli("agent-status", "idle", "--id", sessions[pane])

        active_frames("vertical", "working")
        # Same character counts, different glyph advances.
        title(left, "iiiii")
        title(right, "lllll")
        check_pair("iiiii", "lllll", False, "thin")
        title(left, "Build")
        title(right, "Tests")
        ui.command("drag id:sidebar-divider to 220 280 duration=200")
        cli("split", "visibility", "on", "--target", sessions[left], "--axis", "horizontal")
        until(lambda: "Top" in ui.by_id("agent-"+left)[0]["label"])
        check_pair("Build", "Tests", False, "horizontal")
        active_frames("horizontal", "waiting")
        a, b = "Build the release package", "Run integration tests with fixtures"
        title(left, a)
        title(right, b)
        check_pair(a, b, True, "long")
        ui.command("move 500 350")
        until(lambda: not ui.by_id("hint-content"))
        ui.hover("pane-title-"+left, "Top · "+a)
        assert "Bottom · "+b in ui.by_id("hint-content")[0]["label"]
        ui.shot("tooltip")
        cli("split", "visibility", "off", "--target", sessions[left])
        until(lambda: not ui.by_id("split-divider"))
        title(left, "Hidden")
        title(right, "Tests")
        check_pair("Hidden", "Tests", False, "collapsed", hidden=True)
        assert not ui.by_id("split-divider")
        before = bounds("pane-title-"+left)
        cli("type", r"printf '\033]7501;state=working:app=codex\007\033]0;⠋ Hidden\007'",
            "--id", sessions[left], "--enter")
        until(lambda: "Working" in ui.by_id("agent-"+left)[0]["label"])
        until(lambda: any(s["title"] == "⠋ Hidden" for s in wire.request("list")["value"]))
        ui.frame()
        expect("Hidden │ Tests")
        assert before == bounds("pane-title-"+left)
        ui.shot("working")
        title(right, "Hidden")
        expect("Hidden")
        assert not ui.by_id("pane-title-"+left)
        ui.shot("duplicate")
        layout("rename_tab", tab=tab, name="Custom")
        expect("Custom")
        ui.command("move 500 350")
        until(lambda: not ui.by_id("hint-content"))
        ui.hover("tab-"+tab, "Custom")
        title(left, "Release")
        for pane in (left, right):
            ui.click("agent-"+pane)
            until(lambda: ui.ready(pane))
            expect("Custom")
            assert not ui.by_id("pane-title-"+pane)
        ui.shot("manual")
        layout("use_terminal_title", tab=tab)
        expect("Release │ Hidden")
        layout("move", surface=right, placement={"placement": "tab"})
        layout("focus", surface=left)
        until(lambda: ui.ready(left))
        ui.command("key cmd-p")
        until(lambda: ui.by_id("project-editor"))
        editor = next(s["id"] for s in wire.request("tree", {"revision": None})["value"]["surfaces"]
                      if (s.get("extension") or {}).get("key") == "editor")
        layout("move", surface=editor, placement={"placement": "right", "tab": tab})
        until(lambda: ui.by_id("tab-"+tab) and ui.by_id("split-divider"))
        expect("Release │ Editor")
        ui.click("agent-"+left)
        until(lambda: ui.ready(left))
        ui.click("pane-title-"+editor)
        ui.check_input(left, sessions[left], "input-native")
        expect("Release │ Editor")
        ui.shot("native")
        anchor = tabs()[1]["id"]
        start = bounds("pane-title-"+left)
        end = bounds("tab-"+anchor)
        x = round(start["x"] + start["width"]/2)
        y = round(start["y"] + start["height"]/2)
        drop = round(end["y"] + end["height"]*0.75)
        ui.command(f"down {x} {y}")
        ui.command(f"move {x+12} {y}")
        ui.command(f"move {x} {drop}")
        ui.command(f"up {x} {drop}")
        until(lambda: tabs()[1]["id"] == tab)
        assert tabs()[1]["left"] == left and tabs()[1]["right"] == editor
        print("Split title checks passed")
    finally:
        if ui:
            ui.disconnect()
        if wire:
            wire.close()
        app.terminate()


if __name__ == "__main__":
    main()
