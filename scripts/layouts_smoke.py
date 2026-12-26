#!/usr/bin/env python3
"""Exercise window Layouts with disposable project shells and private sockets."""
import json
import os
import subprocess
from pathlib import Path
import tempfile

from interaction_smoke import UI
from smoke import AppProcess, BIN, Wire, until


def empty_startup(root, saved, env):
    """Reuse the actual empty Layout file in a runtime without projects or helpers."""
    root.mkdir(mode=0o700)
    (root / "layouts.json").write_text(saved)
    control = root / "control.sock"
    app = AppProcess(control, env=env)
    wire = ui = None
    try:
        wire = Wire(control)

        def tree():
            return wire.request("tree", dict(revision=None))["value"]["tree"]

        ui = UI(root, None)
        until(lambda: ui.by_id("layout-first") and not ui.by_id("workspace-status"))
        assert not tree()["workspaces"] and not wire.request("list")["value"]
        ui.click("layout-first")
        until(lambda: ui.by_id("layout-picker"))
        ui.command("key down enter")
        assert ui.by_id("layout-picker")
        ui.escape()
        ui.shot("empty")
        ui.command("key cmd-w")
        until(lambda: not ui.by_id("layout-0"))
        assert not tree()["workspaces"] and not wire.request("list")["value"]
        ui.click("new-tab")
        ui.choose("New Layout")
        until(lambda: ui.by_id("rename-field"))
        ui.escape()
        assert ui.by_id("layout-first") and not wire.request("list")["value"]
        # Explicit project creation leaves the Layout and starts one project shell.
        project = wire.request("layout", dict(action="create_workspace", root=str(root)))["value"]["tree"]["active"]
        tab = until(lambda: next(iter(tree()["workspaces"][0]["tabs"]), None))
        until(lambda: ui.ready(tab["left"]))
        assert tree()["active"] == project and len(wire.request("list")["value"]) == 1
        ui.click("layout-1")
        until(lambda: ui.by_id("layout-first"))
        for background in (True, False):
            launch = wire.request("launch_tab", dict(
                placement=dict(placement="workspace", workspace=project), background=background,
                name="Another", program="/bin/sh", args=[],
            ))["value"]
            surface = launch["surface"]
            if background:
                added = next(t for t in tree()["workspaces"][0]["tabs"] if t["left"] == surface)
                until(lambda: ui.by_id("tab-" + added["id"]))
                assert ui.by_id("layout-first") and not ui.by_id("terminal")
            else:
                ui.check_input(surface, launch["session"]["id"], "launched")
        ui.click("layout-1")
        ui.click("layout-first")
        until(lambda: ui.by_id("layout-option-" + surface))
        ui.click("layout-option-" + surface)
        until(lambda: ui.ready(surface))
        ui.click("layout-more-" + surface)
        ui.choose("Replace Terminal…")
        stale = added["left"]
        until(lambda: ui.by_id("layout-option-" + stale))
        ui.command("move 10 10")
        ui.command("type Another")
        until(lambda: ui.by_id("layout-option-" + stale)[0]["selected"])
        wire.request("layout", dict(action="close", surface=stale))
        until(lambda: not ui.by_id("layout-option-" + stale))
        ui.command("key enter")
        assert ui.by_id("layout-picker")
        ui.escape()
        ui.check_input(surface, launch["session"]["id"], "stale-canceled")
        print("Startup without sessions, launch selection and stale picker target passed.")
    except Exception:
        if ui and ui.process.poll() is None:
            ui.shot("failed")
        raise
    finally:
        if ui:
            ui.disconnect()
        if wire:
            wire.close()
        app.terminate()


def layout_lifecycle(case, env):
    """Check the selected Layout reference against real keyboard delivery."""
    root = Path(tempfile.mkdtemp(prefix=f"tuty-{case}-", dir="/tmp"))
    print(f"{case} artifacts: {root}", flush=True)
    control = root / "control.sock"
    if case in ("navigation", "unconfirmed"):
        gate = root / "delay"
        helper = root / "helper"
        helper.write_text(f"""#!/bin/sh
if test -f '{gate}'; then
    touch '{root}/waiting'
    for attempt in $(seq 1 200); do
        test -f '{gate}' || break
        sleep 0.05
    done
    test ! -f '{gate}' || exit 1
fi
exec '{BIN}/tuty-session' "$@"
""")
        helper.chmod(0o700)
        env = dict(env, TUTY_SESSION_BIN=str(helper))
    app = AppProcess(control, env=env)
    ui = wire = None
    try:
        wire = Wire(control)

        def layout():
            return wire.request("tree", dict(revision=None))["value"]

        def tabs(workspace):
            return next(w["tabs"] for w in layout()["tree"]["workspaces"] if w["id"] == workspace)

        def session(surface):
            return next(s["session"] for s in layout()["surfaces"] if s["id"] == surface)

        def project(name):
            path = root / name
            path.mkdir()
            workspace = wire.request("layout", dict(action="create_workspace", root=str(path)))["value"]["tree"]["active"]
            wire.request("layout", dict(action="set_workspace_collapsed", workspace=workspace, collapsed=False))
            wire.request("launch", dict(workspace=workspace, placement=dict(placement="tab"),
                                        name="Shell", program="/bin/sh", args=[]))
            tab, = tabs(workspace)
            return workspace, tab["id"], tab["left"]

        def mark(name, expected):
            until(lambda: any(t["focused"] and t["label"] == "Terminal ready" for t in ui.by_id("terminal")))
            path = root / name
            ui.type('printf %s "$TUTY_SESSION_ID" > ' + str(path))
            actual = until(lambda: path.read_text() if path.exists() else None)
            assert actual == expected, (name, actual, expected)

        def selected():
            return any(row["selected"] for row in ui.by_id("layout-0"))

        def close_tab(tab):
            ui.command("move id:tab-" + tab)
            ui.frame()
            ui.click("close-tab-" + tab)
            until(lambda: not ui.by_id("tab-" + tab) and not ui.by_id("switching-terminal"))
            assert selected(), "sidebar close left the Layout"

        orchard, a, left = project("Orchard")
        juniper, b, right = project("Juniper")
        first, second = session(left), session(right)
        ui = UI(root, None)
        until(lambda: ui.ready(right))
        ui.click("tab-" + a)
        until(lambda: ui.ready(left))
        ui.click("new-tab")
        ui.choose("New Layout")
        until(lambda: ui.by_id("rename-field"))
        ui.escape()
        ui.click("layout-first")
        until(lambda: ui.by_id("layout-option-" + right))
        ui.click("layout-option-" + right)
        until(lambda: ui.ready(right))
        ui.click("layout-add-" + right)
        ui.choose("Add Right")
        until(lambda: ui.by_id("layout-option-" + left))
        ui.click("layout-option-" + left)
        until(lambda: ui.ready(left))

        if case in ("navigation", "unconfirmed"):
            # A background launch into another project must not change either selection.
            command = [BIN / "tuty", "--socket", control, "--json", "session", "new", "--workspace", juniper]
            background = json.loads(subprocess.check_output(
                [*command, "--no-select", "--", "/bin/sh"], timeout=8))
            other = background["surface"]
            added = next(t for t in tabs(juniper) if t["left"] == other)
            until(lambda: ui.by_id("tab-" + added["id"]))
            assert layout()["tree"]["active"] == orchard and selected()
            mark("background", first)
            if case == "navigation":
                ui.click("tab-" + a)
                until(lambda: ui.ready(left) and not selected())
                # The foreground request starts before Layout reentry, but cannot
                # publish its notification until the new helper has a PID.
                gate.touch()
                with subprocess.Popen([*command, "--", "/bin/sh"], stdout=subprocess.PIPE) as child:
                    try:
                        until((root / "waiting").exists)
                        ui.click("layout-0")
                        until(lambda: selected() and ui.ready(left))
                    finally:
                        gate.unlink(missing_ok=True)
                        result, _ = child.communicate(timeout=8)
                    assert child.returncode == 0
                launched = json.loads(result)
                foreground = next(t for t in tabs(juniper) if t["left"] == launched["surface"])
                until(lambda: ui.by_id("tab-" + foreground["id"]))
                assert selected(), "late navigation overrode newer Layout selection"
                mark("after-late-navigation", first)
                # Re-selecting that same tab is a new, explicit request, even
                # though the service has no reason to advance the tree revision.
                wire.request("layout", dict(action="activate_tab", workspace=juniper, tab=foreground["id"]))
                ui.check_input(launched["surface"], launched["session"]["id"], "same-target")
            else:
                gate.touch()
                try:
                    pending = subprocess.run([*command, "--no-select", "--", "/bin/sh"],
                                             capture_output=True, timeout=8)
                    assert pending.returncode and b"startup could not be confirmed" in pending.stderr
                    item, = [s for s in wire.request("list")["value"] if s["pid"] == 0]
                    target = item["id"]
                    late = next(s["id"] for s in layout()["surfaces"] if s["session"] == target)
                    row = next(t for t in tabs(juniper) if t["left"] == late)
                    until(lambda: ui.by_id("tab-" + row["id"]))
                    ui.click("layout-more-" + left)
                    ui.choose("Replace Terminal…")
                    until(lambda: ui.by_id("layout-option-" + other))
                    assert not ui.by_id("layout-option-" + late), "unconfirmed child offered in picker"
                finally:
                    gate.unlink(missing_ok=True)
                    until(lambda: all(s["pid"] for s in wire.request("list")["value"]))
                until(lambda: ui.by_id("layout-option-" + late))
                ui.click("layout-option-" + late)
                ui.check_input(late, target, "confirmed")
            return
        if case == "find":
            ui.command("key cmd-f")
            until(lambda: ui.by_id("dismiss-find"))
            ui.click("pane-" + right)
            until(lambda: ui.ready(right))
            ui.click("dismiss-find")
            until(lambda: not ui.by_id("dismiss-find"))
            mark("find-receiver", first)
            assert ui.by_id("pane-" + left)[0]["label"] == "Focused layout pane", "Find dismissal left the border on B"
            assert ui.ready(left)
            ui.shot("dismissed")
        elif case == "scratch":
            original_scratch = None
            for key in ("cmd-alt-e", "cmd-alt-g", "cmd-t"):
                ui.click("tab-" + a)
                until(lambda: ui.ready(left))
                ui.command("key cmd-j")
                until(lambda: ui.by_id("scratch-terminal"))
                scratch = session(layout()["tree"]["auxiliary_terminals"][0]["surface"])
                if original_scratch is None:
                    original_scratch = scratch
                assert scratch == original_scratch
                mark("scratch-" + key, scratch)
                ui.click("layout-0")
                until(lambda: ui.ready(left))
                if key == "cmd-t":
                    break
                ui.command("key " + key)
                until(lambda: ui.by_id("return-to-workspace"))
                assert not ui.by_id("scratch-terminal"), key
                ui.click("return-to-workspace")
                mark("return-" + key, first)
        elif case == "close":
            for _ in range(3):
                wire.request("launch_tab", dict(placement=dict(placement="workspace", workspace=juniper),
                                                 background=True, program="/bin/sh", args=[]))
            other, x, y = [t["id"] for t in tabs(juniper) if t["id"] != b]
            until(lambda: ui.by_id("tab-" + y))
            close_tab(other)
            mark("unrelated", first)
            ui.click("tab-" + x, "mods=cmd")
            ui.click("tab-" + y, "mods=cmd")
            ui.click("tab-" + y, "right")
            ui.choose("Close 2 Tabs")
            until(lambda: not ui.by_id("tab-" + x) and not ui.by_id("tab-" + y))
            assert selected()
            mark("group", first)
            close_tab(a)
            assert ui.by_id("layout-closed-" + left)
            assert not any(t["focused"] for t in ui.by_id("terminal"))
            ui.shot("source-closed")
            ui.command("key x")
            ui.click("pane-" + right)
            ui.check_input(right, second, "explicit-choice")
            return
        elif case == "mru":
            subprocess.run([BIN / "tuty", "--socket", control, "session", "move", juniper,
                            "--target", first], check=True, timeout=8)
            until(lambda: "Juniper" in ui.by_id("layout-header-" + left)[0]["label"])
            ui.command("key ctrl-tab")
            until(lambda: ui.by_id("switch-tab-" + a))
            assert ui.by_id("switch-tab-" + a)[0]["selected"], "MRU lost the moved tab"
            ui.command("up 8 8 mods=control")
            ui.check_input(left, first, "moved-tab")
            assert layout()["tree"]["active"] == juniper
            return
        else:
            raise ValueError(case)
        ui.command("key cmd-t")
        until(lambda: len(tabs(orchard)) + len(tabs(juniper)) == 3)
        assert layout()["tree"]["active"] == orchard and len(tabs(orchard)) == 2, "wrong project"
        new = tabs(orchard)[-1]["left"]
        until(lambda: not ui.by_id("switching-terminal") and not selected())
        mark("new-tab", session(new))
        assert not ui.by_id("scratch-terminal") and ui.ready(new)
        if case == "scratch":
            ui.command("key cmd-j")
            until(lambda: ui.by_id("scratch-terminal"))
            mark("scratch-reopened", original_scratch)
    except Exception:
        if ui and ui.process.poll() is None:
            ui.shot("failed")
        raise
    finally:
        if ui:
            ui.disconnect()
        if wire:
            wire.close()
        app.terminate()


def main():
    root = Path(tempfile.mkdtemp(prefix="tuty-layouts-", dir="/tmp"))
    print(f"Layout artifacts: {root}", flush=True)
    control = root / "control.sock"
    env = dict(os.environ, SHELL="/bin/sh")
    app = AppProcess(control, env=env)
    wire = ui = None
    try:
        wire = Wire(control)

        def layout(action, **args):
            return wire.request("layout", dict(action=action, **args))["value"]

        def tree():
            return wire.request("tree", dict(revision=None))["value"]["tree"]

        def processes():
            return {s["id"]: s["pid"] for s in wire.request("list")["value"]
                    if s["status"]["state"] == "running"}

        sessions = {}

        def project(name, direction):
            path = root / name
            path.mkdir()
            workspace = layout("create_workspace", root=str(path))["tree"]["active"]

            def launch(**placement):
                info = wire.request("launch", dict(workspace=workspace, placement=placement,
                                                    name="Build", program="/bin/sh", args=[]))["value"]
                sessions[info["surface"]] = info["session"]["id"]
                return info["surface"]

            first = launch(placement="tab")
            tab = next(w for w in tree()["workspaces"] if w["id"] == workspace)["active_tab"]
            second = launch(placement=direction, tab=tab)
            layout("rename_tab", tab=tab, name="Build")
            layout("focus", surface=first)
            layout("toggle_split", tab=tab)
            layout("set_workspace_collapsed", workspace=workspace, collapsed=False)
            return workspace, tab, first, second

        orchard, a, left, right = project("Orchard", "right")
        juniper, b, top, bottom = project("Juniper", "bottom")
        original = processes()
        initial = tree()["workspaces"]
        assert all(w["tabs"][0]["split_hidden"] for w in initial)
        assert len(original) == 4
        wire.request("attach", dict(id=sessions[right]))
        wire.request("input", dict(id=sessions[right], input={"Text": "echo PEAR_TREE\r"}))
        wire.request("detach")
        ui = UI(root, None)
        until(lambda: ui.ready(top))

        def selected(element):
            return any(row.get("selected") for row in ui.by_id(element))

        def menu(surface, action):
            button = "layout-add-" if action.startswith("Add ") else "layout-more-"
            ui.click(button + surface)
            ui.choose(action)

        def pick(surface):
            until(lambda: ui.by_id("layout-option-" + surface))
            ui.click("layout-option-" + surface)
            until(lambda: not ui.by_id("layout-picker") and ui.ready(surface))

        def mark(surface, filename):
            ui.check_input(surface, sessions[surface], filename)

        def rename(name):
            until(lambda: ui.by_id("rename-field"))
            ui.command("type " + name)
            ui.command("key enter")
            until(lambda: not ui.by_id("rename-field"))

        def switch(target, cancel=False, click=False):
            ui.command("key ctrl-tab")
            until(lambda: selected("switch-" + target))
            if cancel:
                ui.command("key x escape")
            elif click:
                ui.command("click id:switch-" + target + " right")
                until(lambda: not ui.by_id("navigation-switcher"))
            ui.command("up 8 8 mods=control")
            until(lambda: not ui.by_id("navigation-switcher"))

        ui.click("new-tab")
        ui.choose("New Layout")
        rename("Release")
        assert selected("layout-0") and not ui.by_id("terminal")
        storage = root / "layouts.json"
        until(lambda: storage.exists() and json.loads(storage.read_text())["tuty_layouts"][0]["name"] == "Release")
        saved_empty = storage.read_text()
        assert processes() == original
        ui.click("layout-first")
        until(lambda: ui.by_id("layout-option-" + right))
        for surface, side, project_name in ((left, "Left", "Orchard"), (right, "Right", "Orchard"),
                                            (top, "Top", "Juniper"), (bottom, "Bottom", "Juniper")):
            label = ui.by_id("layout-option-" + surface)[0]["label"]
            assert all(part in label for part in (side, "Build", sessions[surface], str(root / project_name))), label
        ui.command("move 10 10")
        ui.command("type Orchard")
        until(lambda: selected("layout-option-" + left))
        ui.command("key down")
        until(lambda: selected("layout-option-" + right))
        until(lambda: "PEAR_TREE" in ui.by_id("layout-preview")[0]["label"])
        # A preview must not take the controlling attachment.
        wire.request("attach", dict(id=sessions[right]))
        wire.request("detach")
        assert not ui.by_id("terminal")
        ui.shot("picker")
        ui.command("key enter")
        mark(right, "hidden-right")
        menu(right, "Add Right")
        until(lambda: ui.by_id("layout-option-" + top))
        assert not ui.by_id("layout-option-" + right)
        pick(top)
        mark(top, "first-project-switch")
        ui.type(f"stty raw -echo; touch {root}/raw; dd bs=1 count=1 of={root}/key 2>/dev/null; stty sane")
        until((root / "raw").exists)
        ui.escape()
        until(lambda: (root / "key").exists() and (root / "key").read_bytes() == b"\x1b")
        assert tree()["workspaces"] == initial
        switch("tab-" + b, cancel=True)
        assert selected("layout-0")
        mark(top, "canceled-mru")
        switch("tab-" + b)
        until(lambda: ui.ready(top) and selected("tab-" + b))
        switch("layout-0", click=True)
        until(lambda: selected("layout-0") and ui.ready(top))
        mark(top, "layout-pointer-switch")
        assert ui.by_id("pane-" + right)
        # Re-selecting the already active service tab is explicit navigation,
        # even though its tree revision and focused session do not change.
        layout("activate_tab", workspace=juniper, tab=b)
        until(lambda: selected("tab-" + b) and ui.ready(top))
        switch("layout-0")
        until(lambda: selected("layout-0") and ui.ready(top))
        menu(top, "Replace Terminal…")
        until(lambda: ui.by_id("layout-picker"))
        ui.command("type SHOULD_NOT_REACH_THE_SHELL")
        ui.command("key enter")
        assert ui.by_id("layout-picker")
        ui.escape()
        mark(top, "cancel")
        menu(top, "Replace Terminal…")
        pick(bottom)
        mark(bottom, "hidden-bottom")
        menu(bottom, "Add Below")
        pick(left)
        menu(right, "Add Below")
        pick(top)
        assert len(ui.by_id("terminal")) == 4
        assert ui.by_id("layout-add-" + top)[0]["disabled"]
        ui.command("drag id:layout-divider-1 to 680 300 duration=180")
        until(lambda: ui.by_id("layout-divider-1")[0]["bounds"]["x"] > 650)
        ui.command("drag id:layout-divider-2 to 400 270 duration=180")
        until(lambda: ui.by_id("layout-divider-2")[0]["bounds"]["y"] < 300)
        ui.click("pane-" + right)
        mark(right, "after-click")
        assert tree()["workspaces"] == initial
        assert processes() == original
        ui.shot("layout")

        def stable_title():
            title, = ui.by_id("title-session")
            region, = ui.by_id("title-drag")
            assert title["label"] == "Release" and title["visible"]
            # The Layout starts at the title inset, without a project prefix.
            assert abs(title["bounds"]["x"] - region["bounds"]["x"]) < 1

        stable_title()
        for width, height in ((540, 430), (320, 410)):
            ui.command(f"resize {width} {height}")
            ui.frame()
            assert bool(ui.by_id("sidebar-divider")) == (width >= 350)
            for surface in (bottom, right):
                ui.click("pane-" + surface)
                until(lambda: ui.ready(surface))
                stable_title()
            for source in sessions:
                menu_bounds = ui.by_id("layout-more-" + source)[0]["bounds"]
                pane = ui.by_id("pane-" + source)[0]["bounds"]
                assert pane["x"] <= menu_bounds["x"]
                assert menu_bounds["x"] + menu_bounds["width"] <= pane["x"] + pane["width"] + 1
            ui.shot(f"layout-{width}")
        ui.command("resize 1000 700")
        ui.frame()
        stable_title()
        ui.click("layout-0", "right")
        ui.choose("Rename Layout")
        rename("Watching")
        ui.close()
        ui = UI(root, None)
        mark(right, "window-reopened")
        ui.command("key cmd-q", allow_disconnect=True)
        assert app.wait(timeout=8) == 0
        ui.disconnect()
        ui = None
        wire.close()
        saved = (root / "layouts.json").read_text()
        assert "PEAR_TREE" not in saved and str(root) not in saved
        assert json.loads(saved)["tuty_layouts"][0]["name"] == "Watching"
        app = AppProcess(control, env=env)
        wire = Wire(control)
        ui = UI(root, None)
        mark(right, "app-reopened")
        assert ui.by_id("layout-divider-1")[0]["bounds"]["x"] > 650
        assert ui.by_id("layout-divider-2")[0]["bounds"]["y"] < 300
        assert processes() == original
        # The focused Layout terminal belongs to Orchard but the service still
        # has Juniper selected. Project commands must target the former.
        for key in ("cmd-alt-e", "cmd-alt-g"):
            assert tree()["active"] == juniper
            ui.command("key " + key)
            until(lambda: ui.by_id("return-to-workspace"))
            assert tree()["active"] == orchard
            ui.click("return-to-workspace")
            until(lambda: ui.ready(left))
            ui.click("tab-" + b)
            until(lambda: ui.ready(top))
            ui.click("layout-0")
            until(lambda: ui.ready(right))
        assert tree()["active"] == juniper
        ui.command("key cmd-t")
        until(lambda: tree()["active"] == orchard and len(tree()["workspaces"][0]["tabs"]) == 2)
        extra = tree()["workspaces"][0]["tabs"][-1]
        until(lambda: ui.ready(extra["left"]))
        after_new = processes()
        assert len(after_new) == 5 and all(after_new.get(s) == pid for s, pid in original.items())
        original = after_new
        ui.click("layout-0")
        until(lambda: ui.ready(right))
        menu(right, "Open Original")
        until(lambda: selected("tab-" + a) and ui.ready(right))
        assert tree()["active"] == orchard
        assert tree()["workspaces"][0]["tabs"][0]["split_hidden"]
        switch("layout-0")
        mark(right, "returned")
        # Moving the source to another tab preserves identity and input.
        layout("move", surface=right, placement=dict(placement="tab"))
        until(lambda: "Right" not in ui.by_id("layout-header-" + right)[0]["label"])
        mark(right, "moved")
        ui.command("key cmd-shift-p")
        until(lambda: ui.by_id("command-palette"))
        ui.command("type New Layout")
        ui.command("key enter")
        rename("Temporary")
        ui.click("layout-first")
        pick(right)
        mark(right, "shared")
        ui.command("key cmd-w")
        until(lambda: not ui.by_id("layout-1"))
        assert processes() == original
        ui.click("layout-0")
        mark(right, "survived-close")
        layout("close", surface=right)
        until(lambda: ui.by_id("layout-closed-" + right))
        assert not any(e["focused"] for e in ui.by_id("terminal"))
        assert processes() == original
        menu(right, "Remove from Layout")
        wire.request("terminate", dict(id=sessions[bottom]))
        until(lambda: sessions[bottom] not in processes())
        replacement = wire.request("restore", dict(surface=bottom))["value"]["session"]["id"]
        assert replacement != sessions[bottom]
        until(lambda: ui.by_id("layout-closed-" + bottom))
        assert not ui.find("id:terminal within=pane-" + bottom)
        for surface in (bottom, top, left):
            menu(surface, "Remove from Layout")
        until(lambda: ui.by_id("layout-first"))
        assert selected("layout-0")
        ui.click("layout-0", "right")
        ui.choose("Close Layout")
        until(lambda: not ui.by_id("layout-0"))
        assert set(processes()) == set(original) - {sessions[bottom]} | {replacement}
        ui.click("tab-" + b)
        until(lambda: ui.ready(top))
        mark(top, "normal")
        assert tree()["active"] == juniper

        # A foreign file appearing during the run must survive. Surface the
        # storage error and retry on the next change once storage is available.
        until(lambda: not json.loads(storage.read_text())["tuty_layouts"])
        storage.write_text("foreign data")
        ui.click("new-tab")
        ui.choose("New Layout")
        rename("Transient")
        until(lambda: ui.by_id("layout-save-warning"))
        assert storage.read_text() == "foreign data"
        storage.rename(root / "foreign-data")
        ui.command("key cmd-w")
        until(lambda: storage.exists() and not ui.by_id("layout-save-warning")
              and not json.loads(storage.read_text())["tuty_layouts"])
        print("Layout picker, PTY identity, split resizing, MRU, persistence and source loss passed.")
    except Exception:
        if ui and ui.process.poll() is None:
            ui.shot("failed")
        raise
    finally:
        if ui:
            ui.disconnect()
        if wire:
            wire.close()
        app.terminate()
    empty_startup(root / "empty", saved_empty, env)
    for case in ("find", "scratch", "close", "mru", "navigation", "unconfirmed"):
        layout_lifecycle(case, env)


if __name__ == "__main__":
    main()
