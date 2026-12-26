#!/usr/bin/env python3
"""Exercise the native workspace window with real shells and a private server."""
import json
import os
from pathlib import Path
import shlex
import subprocess
import tempfile
import re

from smoke import AppProcess, BIN, Wire, Window, until


def main():
    root = Path(tempfile.mkdtemp(prefix="tuty-workspace-", dir="/tmp"))
    root.chmod(0o700)
    print(f"Workspace artifacts: {root}", flush=True)
    server = AppProcess(root / "control.sock")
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
            return window.command(f"find id:terminal within=pane-{id}")["elements"]

        def palette(query=None):
            return any(
                element["focused"] and (query is None or element["value"] == query)
                for element in window.command("find role:textinput within=command-palette")["elements"]
            )

        def switch_selected(kind, id):
            return any(row.get("selected") and row["visible"] for row in shown(f"switch-{kind}-{id}"))

        def row_edge(kind, id):
            bounds = shown(f"switch-{kind}-{id}")[0]["bounds"]
            return f"{int(bounds['x'] + bounds['width'] - 6)} {int(bounds['y'] + bounds['height'] / 2)}"

        def release_control():
            # Driver key commands dispatch key events, so use the pointer
            # command's modifier restoration to dispatch the Control release.
            window.command("up 8 8 mods=control")
            until(lambda: not shown("navigation-switcher"))

        def mark(name, context, expected_session):
            id = next(item["id"] for item in tree()["surfaces"] if item["session"] == expected_session)
            until(lambda: any(element["label"] == "Terminal ready" for element in pane(id))
                  and not shown("switching-terminal"))
            path = root / name
            window.type('printf "%s\\n%s\\n" "$PWD" "$TUTY_SESSION_ID" > ' + shlex.quote(str(path)))
            text = until(lambda: path.read_text() if path.exists() else None)
            pwd, observed = text.splitlines()
            assert Path(pwd).resolve() == (root / context).resolve()
            assert observed == expected_session, (name, observed, expected_session)

        until(lambda: pane(surface))
        mark("main-start", "Alpha", session)
        window.command("key cmd-f")
        until(lambda: shown("match-case"))
        window.command("type printf")
        until(lambda: any(e["label"].startswith("1 / ") for e in shown("terminal-find-count")))
        window.command("key cmd-g")
        window.command("key escape")
        until(lambda: not shown("match-case"))

        def set_context(id, text):
            return layout("control_tab", session=id, operation={"operation": "context", "text": text})

        set_context(second["session"]["id"], "Review beta")
        set_context(session, "Review alpha")
        until(lambda: any(element["label"] == "Review alpha" for element in shown("tab-context")))
        layout("activate_workspace", workspace=b)
        until(lambda: any(element["label"] == "Review beta" for element in shown("tab-context")))
        set_context(second["session"]["id"], None)
        until(lambda: not shown("tab-context"))
        set_context(session, None)
        layout("activate_workspace", workspace=a)
        until(lambda: any(element.get("selected") for element in shown(f"tab-{tab_a}")))
        checked.append("title bar follows each tab's automation context")

        def mail_command(name):
            window.command("key cmd-shift-p")
            until(palette)
            window.command("type " + name)
            window.command("key enter")
            until(lambda: shown("mailbox-dialog"))

        destination_id = second["session"]["id"]
        mail_command("Send Message")
        until(lambda: shown(f"mail-to-{destination_id}"))
        window.command(f"click id:mail-to-{destination_id}")
        window.command("click role:multilinetextinput within=mailbox-dialog")
        window.command("type First line from Alpha")
        window.command("key enter")
        window.command("type Second line from Alpha")
        layout("activate_workspace", workspace=b)
        window.command("click id:mail-send")
        until(lambda: any(element["label"] == "Message queued." for element in shown("mail-notice")))
        window.command("key escape")
        until(lambda: not shown("mailbox-dialog"))
        until(lambda: any(element.get("selected") for element in shown(f"tab-{tab_b}")))

        batch = wire.request("read_messages", {"id": destination_id})["value"]
        assert len(batch["messages"]) == 1, batch
        message = batch["messages"][0]
        assert message["from"] == session and message["to"] == destination_id
        assert message["body"] == "First line from Alpha\nSecond line from Alpha", message
        mail_command("Open Inbox")
        until(lambda: shown(f"mail-message-{message['id']}"))
        assert shown(f"mail-copy-{message['id']}")
        window.command(f"click id:mail-ack-{message['id']}")
        until(lambda: not shown(f"mail-message-{message['id']}"))
        assert not wire.request("read_messages", {"id": destination_id})["value"]["messages"]
        window.command("key escape")
        layout("activate_workspace", workspace=a)
        until(lambda: not shown("mailbox-dialog") and any(element.get("selected") for element in shown(f"tab-{tab_a}")))
        if shown(f"tab-{tab_b}"):
            window.command(f"click id:expand-{b}")
            until(lambda: not shown(f"tab-{tab_b}"))
        checked.append("palette sends and acknowledges a multiline message by stable session ID")

        assert shown(f"tab-{tab_a}") and not shown(f"tab-{tab_b}")
        window.command(f"click id:expand-{a}")
        until(lambda: not shown(f"tab-{tab_a}"))
        window.command(f"click id:workspace-{a}")
        until(lambda: not shown("switching-terminal"))
        assert not shown(f"tab-{tab_a}")
        window.command(f"click id:expand-{a}")
        window.command(f"click id:expand-{b}")
        until(lambda: shown(f"tab-{tab_b}"))
        assert tree()["tree"]["active"] == a
        window.command(f"click id:tab-{tab_b}")
        until(lambda: tree()["tree"]["active"] == b)
        mark("tree-beta", "Beta", second["session"]["id"])
        window.command(f"click id:tab-{tab_a}")
        until(lambda: tree()["tree"]["active"] == a)
        mark("tree-alpha", "Alpha", session)
        assert not shown("main-tabs")
        checked.append("collapsible workspace tree switches duplicate tabs by ID")

        def cli(*args):
            return subprocess.check_output(
                [BIN / "tuty", "--socket", root / "control.sock", "--json", *args], timeout=5)

        assert json.loads(cli("workspace", "collapse", "--target", b)) == b
        until(lambda: not shown(f"tab-{tab_b}"))
        revision = tree()["tree"]["revision"]
        cli("workspace", "collapse", "--target", b)
        assert tree()["tree"]["revision"] == revision
        assert tree()["tree"]["active"] == a and workspace(a)["active_tab"] == tab_a
        assert json.loads(cli("workspace", "expand", "--target", b)) == b
        until(lambda: shown(f"tab-{tab_b}"))
        cli("sidebar", "collapse")
        until(lambda: shown(f"tab-{tab_a}") and not shown(f"tab-{tab_b}"))
        window.command("key cmd-shift-p")
        until(palette)
        window.command("type Expand Workspaces")
        window.command("key enter")
        until(lambda: shown(f"tab-{tab_b}") and not palette())
        assert not workspace(a)["collapsed"] and not workspace(b)["collapsed"]
        checked.append("CLI and palette share persisted workspace disclosure without moving focus")

        launch(a)
        recent = workspace(a)["active_tab"]
        launch(a)
        oldest = workspace(a)["active_tab"]
        until(lambda: pane(next(t["left"] for t in workspace(a)["tabs"] if t["id"] == oldest)))
        layout("activate_tab", workspace=a, tab=recent)
        recent_surface = next(tab["left"] for tab in workspace(a)["tabs"] if tab["id"] == recent)
        until(lambda: pane(recent_surface))
        layout("activate_tab", workspace=a, tab=tab_a)
        mark("before-tab-switch", "Alpha", session)
        window.command("key ctrl-tab")
        until(lambda: switch_selected("tab", recent))
        assert workspace(a)["active_tab"] == tab_a
        assert shown(f"switch-tab-{tab_b}")
        # A non-activating middle press keeps Control held across driver commands.
        window.command("down 8 8 middle mods=control")
        window.command(f"move id:switch-tab-{oldest}")
        until(lambda: switch_selected("tab", oldest))
        window.command("key ctrl-shift-tab")
        until(lambda: switch_selected("tab", recent))
        window.command(f"move id:switch-tab-{oldest}")
        assert switch_selected("tab", recent), "the stationary pointer reclaimed keyboard selection"
        window.command(f"move id:switch-tab-{tab_b}")
        until(lambda: switch_selected("tab", tab_b))
        window.command(f"move id:switch-tab-{oldest}")
        until(lambda: switch_selected("tab", oldest))
        window.command("wait 130")
        window.command("screenshot " + str(root / "tab-switcher-hover.png"))
        window.command(f"up id:switch-tab-{oldest} middle")
        until(lambda: workspace(a)["active_tab"] == oldest and not shown("navigation-switcher"))
        oldest_surface = next(tab["left"] for tab in workspace(a)["tabs"] if tab["id"] == oldest)
        until(lambda: any(element["focused"] for element in pane(oldest_surface)))
        layout("activate_tab", workspace=a, tab=recent)
        until(lambda: pane(recent_surface))
        layout("activate_tab", workspace=a, tab=tab_a)
        mark("before-keyboard-tab-switch", "Alpha", session)
        window.command("key ctrl-tab")
        until(lambda: switch_selected("tab", recent))
        click_point = row_edge("tab", oldest)
        window.command("key escape")
        release_control()
        window.command(f"move {click_point}")
        window.command("key ctrl-tab")
        until(lambda: switch_selected("tab", recent))
        window.command("key ctrl-tab")
        until(lambda: switch_selected("tab", oldest))
        window.command("key ctrl-shift-tab")
        until(lambda: switch_selected("tab", recent))
        window.command(f"move id:switch-tab-{tab_b}")
        until(lambda: switch_selected("tab", tab_b))
        window.command("key x cmd-t escape")
        release_control()
        mark("canceled-tab-switch", "Alpha", session)
        assert len(workspace(a)["tabs"]) == 3

        window.command("key ctrl-tab")
        until(lambda: switch_selected("tab", recent))
        window.command(f"down {row_edge('tab', oldest)} mods=control")
        until(lambda: not shown("navigation-switcher") and workspace(a)["active_tab"] == oldest)
        until(lambda: any(element["focused"] for element in pane(oldest_surface)))
        window.command(f"up {click_point}")
        assert workspace(a)["active_tab"] == oldest
        layout("activate_tab", workspace=a, tab=recent)
        until(lambda: pane(recent_surface))
        layout("activate_tab", workspace=a, tab=tab_a)
        mark("after-pointer-tab-switch", "Alpha", session)

        window.command("key ctrl-tab")
        until(lambda: switch_selected("tab", recent))
        release_control()
        until(lambda: pane(recent_surface) and workspace(a)["active_tab"] == recent)
        window.command("key ctrl-tab")
        until(lambda: switch_selected("tab", tab_a))
        release_control()
        mark("returned-by-tab-switch", "Alpha", session)
        window.command("key ctrl-tab")
        until(lambda: switch_selected("tab", recent))
        layout("close_tab", workspace=a, tab=recent)
        until(lambda: not shown("navigation-switcher"))
        release_control()
        assert workspace(a)["active_tab"] == tab_a
        layout("close_tab", workspace=a, tab=oldest)
        checked.append("tab switcher hover, keyboard handoff, edge click, focus, Escape and stale target cancellation")

        window.command("screenshot " + str(root / "main-dark.png"))
        window.command("click id:toggle-sidebar")
        until(lambda: not shown(f"tab-{tab_a}"))
        window.command("click id:toggle-sidebar")
        until(lambda: shown(f"tab-{tab_a}"))
        window.command("drag 218 250 to 470 250 duration=240")
        until(lambda: pane(surface)[0]["bounds"]["x"] > 400)
        window.command("resize 500 540")
        until(lambda: pane(surface)[0]["bounds"]["width"] >= 199)
        window.command("resize 1000 700")
        until(lambda: pane(surface)[0]["bounds"]["x"] > 400)
        window.command("drag 468 250 to 220 250 duration=240")
        until(lambda: pane(surface)[0]["bounds"]["x"] < 230)
        checked.append("sidebar resize preserves terminal space and preferred width")

        window.command("key cmd-d")
        split = until(lambda: next((tab for tab in workspace(a)["tabs"] if tab["right"]), None))
        until(lambda: pane(split["right"]) if not shown("switching-terminal") else None)
        for key in ("cmd-d", "cmd-shift-enter"):
            window.command("key " + key)
            until(lambda: not shown("split-divider"))
            window.command("key " + key)
            until(lambda: shown("split-divider"))
            assert next(item["session"] for item in tree()["surfaces"] if item["id"] == split["left"]) == session
        divider = until(lambda: shown("split-divider"))[0]["bounds"]
        x = round(divider["x"] + divider["width"] / 2)
        y = round(divider["y"] + divider["height"] / 2)
        window.command(f"drag {x} {y} to {x + 80} {y} duration=320")
        resized = until(lambda: next(
            (tab["ratio"] for tab in workspace(a)["tabs"] if tab["id"] == tab_a and tab["ratio"] != 500),
            None,
        ))
        window.command("screenshot " + str(root / "split-dark.png"))
        checked.append("mouse split resize")

        def set_split(mode, axis=None):
            wire.request("set_split", dict(session=session, mode=mode, axis=axis))

        layout("focus", surface=surface)
        set_split("off")
        until(lambda: pane(surface) and not pane(split["right"]) and not shown("split-divider"))
        window.command("key cmd-shift-p")
        until(palette)
        window.command("type Show Split")
        window.command("key enter")
        until(lambda: pane(split["right"]) and shown("split-divider"))

        set_split("on", "horizontal")
        divider = until(lambda: next((row["bounds"] for row in shown("split-divider")
                                      if row["bounds"]["width"] > row["bounds"]["height"]), None))
        until(lambda: pane(surface) and pane(split["right"]) and
              pane(split["right"])[0]["bounds"]["y"] > pane(surface)[0]["bounds"]["y"])
        x = round(divider["x"] + divider["width"] / 2)
        y = round(divider["y"] + divider["height"] / 2)
        window.command(f"drag {x} {y} to {x} {y - 60} duration=320")
        until(lambda: next(tab for tab in workspace(a)["tabs"] if tab["id"] == tab_a)["ratio"] < resized)
        set_split("on", "vertical")
        layout("resize", tab=tab_a, ratio=resized)
        until(lambda: next((row for row in shown("split-divider")
                            if row["bounds"]["height"] > row["bounds"]["width"]), None))
        checked.append("hide, palette show, and drag a stacked split without replacing its panes")

        def move_split(workspace_id):
            subprocess.run([BIN / "tuty", "--socket", root / "control.sock", "session", "move",
                            workspace_id, "--target", session], check=True, capture_output=True, timeout=5)
            until(lambda: tree()["tree"]["active"] == workspace_id)
            def moved_row_is_visible():
                moved = shown(f"tab-{tab_a}")
                beta = shown(f"workspace-{b}")
                return bool(moved and beta and
                            (moved[0]["bounds"]["y"] > beta[0]["bounds"]["y"]) == (workspace_id == b))

            until(moved_row_is_visible)
            moved = next(tab for tab in workspace(workspace_id)["tabs"] if tab["id"] == tab_a)
            assert (moved["left"], moved["right"], moved["ratio"]) == (split["left"], split["right"], resized)
            until(lambda: pane(split["left"]) and pane(split["right"]))

        move_split(b)
        mark("split-across-projects", "Alpha", session)
        move_split(a)
        checked.append("CLI moves a whole split between projects while both panes stay live")



        def start_tab_drag(tab):
            until(lambda: not shown("switching-terminal"))
            bounds = until(lambda: shown(f"tab-{tab}"))[0]["bounds"]
            x = round(bounds["x"] + bounds["width"] / 2)
            y = round(bounds["y"] + bounds["height"] / 2)
            window.command(f"down {x} {y}")
            window.command(f"move {x + 12} {y}")

        def reorder_before(tab, anchor):
            start_tab_drag(tab)
            bounds = until(lambda: shown(f"tab-{anchor}"))[0]["bounds"]
            x = round(bounds["x"] + bounds["width"] * .5)
            y = round(bounds["y"] + bounds["height"] * .25)
            window.command(f"move {x} {y}")
            window.command(f"up {x} {y}")

        window.command("key cmd-t")
        main_extra = until(lambda: next((tab for tab in workspace(a)["tabs"] if tab["id"] != tab_a), None))
        reorder_before(main_extra["id"], tab_a)
        until(lambda: workspace(a)["tabs"][0]["id"] == main_extra["id"])
        assert [(tab["left"], tab["right"], tab["ratio"]) for tab in workspace(a)["tabs"]
                if tab["id"] == tab_a] == [(split["left"], split["right"], resized)]
        layout("close_tab", workspace=a, tab=main_extra["id"])
        until(lambda: pane(surface))
        checked.append("sidebar reorders a split without changing its layout")

        window.command("key cmd-shift-p")
        until(lambda: palette())
        window.command("type delay=2 Build")
        until(lambda: palette("Build"))
        window.command("key down enter")
        until(lambda: tree()["tree"]["active"] == b and workspace(b)["active_tab"] == tab_b)
        mark("duplicate-beta", "Beta", second["session"]["id"])
        checked.append("keyboard selection between duplicate tab names")

        layout("focus", surface=surface)
        until(lambda: pane(surface))

        def terminal_size(name):
            path = root / name
            window.type("stty size > " + shlex.quote(str(path)))
            value = until(lambda: path.read_text().split() if path.exists() else None)
            assert len(value) == 2, value
            return tuple(map(int, value))

        mark("before-settings", "Alpha", session)
        initial_geometry = terminal_size("initial-size")
        window.command("key cmd-,")
        until(lambda: shown("appearance-settings"))
        assert len(window.command("windows")["windows"]) == 1
        assert all(not w["visible"] for w in window.command("windows")["windows"])
        until(lambda: shown("appearance-settings"))
        for page in ("General", "Interface", "Terminal", "Appearance"):
            window.command("click id:" + page)
            window.command("screenshot " + str(root / (page + "-dark.png")))

        def choose_dark(theme):
            window.command("click id:dark-theme")
            until(lambda: any(e["focused"] for e in window.command("find role:textinput")["elements"]))
            window.command("type delay=2 " + theme)
            window.command("key enter")
            until(lambda: any(theme in e["value"] for e in shown("dark-theme")))

        def signature_theme(name, background, selection):
            image = root / f"settings-{name}.png"
            window.command("screenshot " + str(image))
            # Normalize Retina captures to the 1000-point window set above.
            bitmap = image.with_suffix(".bmp")
            subprocess.run(["sips", "--resampleWidth", "1000", "-s", "format", "bmp",
                            image, "--out", bitmap], check=True, stdout=subprocess.DEVNULL)
            data = bitmap.read_bytes()
            bitmap.unlink()
            offset = int.from_bytes(data[10:14], "little")
            height = int.from_bytes(data[22:26], "little", signed=True)
            depth = int.from_bytes(data[28:30], "little") // 8
            for control in ("Appearance", "theme-light" if name == "porcelain" else "theme-dark"):
                bounds = shown(control)[0]["bounds"]
                x, y = round(bounds["x"]), round(bounds["y"])
                width, rows = round(bounds["width"]), round(bounds["height"])
                pixels = 0
                for row in range(y, y + rows):
                    line = height - 1 - row if height > 0 else row
                    start = offset + (line * 1000 + x) * depth
                    pixels += data[start:start + width * depth].count(bytes.fromhex(selection)[::-1])
                assert pixels > width * rows / 4, (name, control, pixels, bounds)
            window.command("key escape")
            until(lambda: not shown("appearance-settings"))
            mark("shell-" + name, "Alpha", session)
            image = root / f"shell-{name}.png"
            window.command("screenshot " + str(image))
            # macOS ships sips. BMP exposes the terminal fill as BGR bytes.
            bitmap = image.with_suffix(".bmp")
            subprocess.run(["sips", "-c", "200", "200", "-s", "format", "bmp", image, "--out", bitmap],
                           check=True, stdout=subprocess.DEVNULL)
            data = bitmap.read_bytes()
            bitmap.unlink()
            assert data.count(bytes.fromhex(background)[::-1]) > 10000, name
            window.command("key cmd-,")
            until(lambda: shown("appearance-settings"))
            window.command("click id:Appearance")

        assert shown("dock-auto")[0]["selected"]
        for icon in ("dock-orange", "dock-plum", "dock-auto"):
            window.command("click id:" + icon)
            until(lambda: shown(icon)[0]["selected"])
        signature_theme("dark", "000000", "262626")
        choose_dark("Tuty Aubergine")
        signature_theme("aubergine", "1c181e", "352e39")
        window.command("click id:theme-light")
        signature_theme("porcelain", "fff8ee", "e1cdd4")
        window.command("click id:theme-dark")
        if theme := os.environ.get("TUTY_TEST_DARK_THEME"):
            choose_dark(theme)
            window.command("screenshot " + str(root / "imported-theme.png"))
            checked.append("selected installed Zed theme " + theme)
        checked.append("signature themes repaint the same live shell")
        window.command("click id:theme-light")
        for page, control, font in (
            ("Appearance", "interface-font", "Helvetica"),
            ("Terminal", "terminal-font", "Monaco"),
        ):
            window.command("click id:" + page)
            window.command(f"click id:{control}")
            until(lambda: any(element["focused"] for element in window.command("find role:textinput")["elements"]))
            window.command("type delay=2 " + font)
            window.command("key enter")
            until(lambda: any(element["value"] == font for element in shown(control)))
        window.command("click id:terminal-size-increase")
        window.command("click id:terminal-size-increase")
        window.command("click id:Appearance")
        window.command("click id:interface-size-increase")
        appearance_path = root / "settings.toml"

        def appearance():
            if not appearance_path.exists():
                return {}
            # Read only the simple scalar fields asserted by this smoke on macOS Python 3.9.
            fields = {}
            section = None
            for line in appearance_path.read_text().splitlines():
                if line.startswith("["):
                    section = line
                match = re.fullmatch(r'(theme|interface_size|interface_font|terminal_size|terminal_font) = ("[^"]*"|[0-9]+)', line)
                if match and (match[1] != "theme" or section == "[appearance]"):
                    fields[match[1]] = json.loads(match[2])
            return fields

        until(lambda: appearance().get("terminal_size") == 16)
        assert appearance()["interface_size"] == 16
        assert appearance()["theme"] == "light"
        assert appearance()["interface_font"] == "Helvetica"
        assert appearance()["terminal_font"] == "Monaco"
        for page in ("General", "Interface", "Terminal", "Appearance"):
            window.command("click id:" + page)
            window.command("screenshot " + str(root / (page + "-light.png")))
        window.command("key escape")
        until(lambda: not shown("appearance-settings"))
        mark("after-settings-escape", "Alpha", session)
        changed_geometry = terminal_size("changed-size")
        assert changed_geometry[0] < initial_geometry[0], (initial_geometry, changed_geometry)
        window.command("screenshot " + str(root / "terminal-light.png"))
        checked.append("appearance updates a live PTY and Escape restores terminal focus")

        window.command("key cmd-shift-p")
        window.command("type SHOULD_NOT_REACH_THE_SHELL")
        window.command("key escape")
        mark("palette-continued", "Alpha", session)
        assert workspace(a)["tabs"][0]["focus"] == surface
        window.command("screenshot " + str(root / "workspace.png"))
        checked.append("canceling the palette preserves terminal focus")

        original_tab = workspace(a)["active_tab"]
        tabs_before = {tab["id"] for tab in workspace(a)["tabs"]}
        window.command("key cmd-t")
        extra_tab = until(lambda: next((tab for tab in workspace(a)["tabs"]
                                       if tab["id"] not in tabs_before
                                       and tab["id"] == workspace(a)["active_tab"]), None))
        extra_session = next(item["session"] for item in tree()["surfaces"] if item["id"] == extra_tab["left"])
        mark("before-switch-from-new-tab", "Alpha", extra_session)
        window.command("key ctrl-tab")
        until(lambda: switch_selected("tab", original_tab))
        release_control()
        mark("tab-switched", "Alpha", session)
        layout("close_tab", workspace=a, tab=extra_tab["id"])

        window.command("key ctrl-cmd-tab")
        until(lambda: switch_selected("workspace", b))
        assert tree()["tree"]["active"] == a
        window.command("wait 130")
        window.command("screenshot " + str(root / "workspace-switcher.png"))
        release_control()
        mark("workspace-switched", "Beta", second["session"]["id"])
        window.command("key ctrl-cmd-tab")
        until(lambda: switch_selected("workspace", a))
        point = row_edge("workspace", a)
        # GPUI emits a Right press with Control cleared for macOS Control-primary.
        window.command(f"down {point} right")
        until(lambda: not shown("navigation-switcher"))
        mark("workspace-returned", "Alpha", session)
        # If Control is released first, GPUI delivers a Left release.
        release_control()
        assert tree()["tree"]["active"] == a
        assert any(element["focused"] for element in pane(surface))
        assert not window.command("find role:menu")["elements"]
        window.command("key ctrl-tab")
        until(lambda: switch_selected("tab", workspace(b)["active_tab"]))
        release_control()
        mark("global-tab-beta", "Beta", second["session"]["id"])
        window.command("key ctrl-tab")
        until(lambda: switch_selected("tab", original_tab))
        release_control()
        mark("global-tab-alpha", "Alpha", session)
        window.command("key cmd-[")
        mark("back-beta", "Beta", second["session"]["id"])
        window.command("key cmd-]")
        mark("forward-alpha", "Alpha", session)
        assert workspace(a)["active_tab"] == original_tab
        assert workspace(a)["tabs"][0]["focus"] == surface

        extra_projects = [project(f"Project {index}") for index in range(9)]
        layout("activate_workspace", workspace=b)
        mark("seed-workspace-mru", "Beta", second["session"]["id"])
        layout("activate_workspace", workspace=a)
        layout("rename_tab", tab=original_tab, name="Workspace switcher test")
        until(lambda: any(row["label"] == "Workspace switcher test" for row in shown(f"tab-{original_tab}")))
        mark("before-workspace-wrap", "Alpha", session)
        window.command("key ctrl-cmd-tab")
        until(lambda: switch_selected("workspace", b))
        offscreen = next(
            id for id in extra_projects
            if not any(row["visible"] for row in shown(f"switch-workspace-{id}"))
        )
        window.command(f"scroll id:switch-workspace-{b} 0 -500 line")
        until(lambda: any(row["visible"] for row in shown(f"switch-workspace-{offscreen}")))
        window.command(f"move id:switch-workspace-{offscreen}")
        until(lambda: switch_selected("workspace", offscreen))
        window.command("key escape")
        release_control()
        window.command("key ctrl-cmd-shift-tab")
        until(lambda: any(switch_selected("workspace", id) for id in extra_projects))
        window.command("key escape")
        release_control()
        assert tree()["tree"]["active"] == a
        for id in extra_projects:
            for tab in workspace(id)["tabs"]:
                layout("close_tab", workspace=id, tab=tab["id"])
            layout("close_workspace", workspace=id)
        checked.append("workspace switcher accepts the mapped Control-click, scrolls, wraps and restores pane focus")

        layout("move", surface=surface, placement={"placement": "right", "tab": original_tab})
        until(lambda: workspace(a)["tabs"][0]["right"] == surface and pane(surface))
        mark("right-pane", "Alpha", session)
        window.command("screenshot " + str(root / "split.png"))
        window.close(force=True)
        window = Window(root, None)
        mark("before-reset", "Alpha", session)
        reopened_geometry = terminal_size("reopened-size")
        window.command("key cmd-shift-p")
        until(lambda: palette())
        window.command("type delay=2 Settings")
        until(lambda: palette("Settings"))
        window.command("key enter")
        until(lambda: shown("appearance-settings"))
        assert len(window.command("windows")["windows"]) == 1
        until(lambda: shown("appearance-settings"))
        assert appearance()["theme"] == "light"
        saved_preferences = appearance_path.read_bytes()
        window.command("resize 320 520")
        until(lambda: shown("settings-sections"))
        window.command("click id:settings-search")
        window.command("type blink")
        until(lambda: shown("help-blink-cursor"))
        assert shown("reset-appearance")[0]["label"] == "Reset All…"
        window.command("screenshot " + str(root / "reset-filtered.png"))

        def request_reset():
            window.command("click id:reset-appearance")
            until(lambda: any(e["focused"] for e in shown("cancel-reset")))
            for button in ("cancel-reset", "confirm-reset"):
                bounds = shown(button)[0]["bounds"]
                assert 0 <= bounds["x"] < bounds["x"] + bounds["width"] <= 320
                assert 0 <= bounds["y"] < bounds["y"] + bounds["height"] <= 520

        for cancel in ("key escape", "key enter", "click id:cancel-reset"):
            request_reset()
            window.command("screenshot " + str(root / "reset-confirmation.png"))
            window.command(cancel)
            until(lambda: not shown("confirm-reset") and shown("help-blink-cursor"))
            assert appearance_path.read_bytes() == saved_preferences
        request_reset()
        window.command("key tab")
        until(lambda: any(e["focused"] for e in shown("confirm-reset")))
        window.command("key enter")
        until(lambda: not shown("confirm-reset") and shown("help-blink-cursor"))
        until(lambda: any(e["focused"] for e in shown("settings-search")))
        until(lambda: appearance().get("theme") == "dark")
        window.command("screenshot " + str(root / "reset-confirmed.png"))
        window.command("resize 1000 700")
        checked.append("filtered Reset All preserves preferences on cancel and requires explicit confirmation")
        assert appearance()["terminal_size"] == 14
        assert appearance()["interface_size"] == 15
        current_tab = workspace(a)["tabs"][0]
        other_surface = current_tab["left"]
        assert other_surface != surface
        other_session = next(item["session"] for item in tree()["surfaces"] if item["id"] == other_surface)
        layout("focus", surface=other_surface)
        until(lambda: any(element["label"] == "Focused terminal pane" for element in shown(f"pane-{other_surface}")))
        window.command("click id:done-appearance")
        until(lambda: not shown("appearance-settings"))
        mark("focus-changed-during-settings", "Alpha", other_session)
        assert workspace(a)["tabs"][0]["focus"] == other_surface
        checked.append("closing Settings preserves an external focus change")

        layout("focus", surface=surface)
        until(lambda: any(element["label"] == "Focused terminal pane" for element in shown(f"pane-{surface}")))
        mark("reopened-window", "Alpha", session)
        reset_geometry = terminal_size("reset-size")
        assert reset_geometry[0] > reopened_geometry[0], (reopened_geometry, reset_geometry)
        checked.append("persisted settings reload and reset without replacing the session")

        saved = root / "Alpha" / "saved"
        saved.mkdir()
        changed_dir = root / "changed-dir"
        window.type(f"cd {shlex.quote(str(saved))} && pwd > {shlex.quote(str(changed_dir))}")
        until(changed_dir.exists)
        cli("workspace", "collapse", "--target", b)
        until(lambda: not shown(f"tab-{tab_b}"))

        window.command("key cmd-,")
        until(lambda: shown("appearance-settings"))
        assert len(window.command("windows")["windows"]) == 1
        until(lambda: shown("appearance-settings"))
        window.command("click id:Appearance")
        window.command("click id:theme-light")
        window.command("click id:Terminal")
        window.command("click id:terminal-size-increase")
        window.command("click id:terminal-size-increase")
        window.command("key cmd-q", allow_disconnect=True)
        assert window.process.wait(timeout=5) == 0
        assert appearance()["theme"] == "light"
        assert appearance()["terminal_size"] == 16
        checked.append("normal quit drains queued appearance changes")
        window.close()
        window = None
        wire.close()
        wire = None
        server = AppProcess(root / "control.sock")
        def reconnect():
            try:
                return Wire(root / "control.sock")
            except OSError:
                return None
        wire = until(reconnect)
        window = Window(root, None)
        live = next(item for item in wire.request("list")["value"] if item["id"] == session)
        assert live["pid"] == pid

        def session_for(id):
            return next(item["session"] for item in tree()["surfaces"] if item["id"] == id)

        replacement = until(lambda: session_for(surface))
        assert replacement == session
        assert session_for(second["surface"]) == second["session"]["id"]
        until(lambda: any(element["label"] == "Terminal ready" for element in pane(surface)))
        restored_dir = root / "restored-dir"
        window.type(f"pwd > {shlex.quote(str(restored_dir))}")
        until(lambda: restored_dir.exists() and restored_dir.read_text().strip())
        assert Path(restored_dir.read_text().strip()).resolve() == saved.resolve()
        layout("activate_tab", workspace=b, tab=tab_b)
        assert session_for(second["surface"]) == second["session"]["id"]
        assert workspace(b)["collapsed"] is True
        until(lambda: pane(second["surface"]) and not shown(f"tab-{tab_b}"))
        checked.append("app restart reconnects visible shells and preserves their saved folders")

        layout("activate_tab", workspace=a, tab=tab_a)
        until(lambda: any(element["focused"] for element in pane(surface)))
        window.command("key cmd-shift-p")
        until(palette)
        window.command("type Duplicate Session")
        window.command("key enter")
        duplicate = until(lambda: next((tab for tab in workspace(a)["tabs"]
                                      if tab["id"] == workspace(a)["active_tab"] and tab["id"] != tab_a), None))
        order = [tab["id"] for tab in workspace(a)["tabs"]]
        assert order[order.index(tab_a) + 1] == duplicate["id"]
        duplicate_session = session_for(duplicate["left"])
        assert duplicate["right"] is None and duplicate_session != session
        until(lambda: any(element["focused"] for element in pane(duplicate["left"])))
        duplicate_info = next(item for item in wire.request("list")["value"] if item["id"] == duplicate_session)
        assert Path(duplicate_info["cwd"]).samefile(saved)
        checked.append("palette duplicates a tab as a new shell in its focused pane's directory")

        window.command("key cmd-w")
        until(lambda: not shown(f"tab-{duplicate['id']}"))
        window.command("key cmd-shift-t")
        until(lambda: any(element["focused"] for element in pane(duplicate["left"])))
        assert session_for(duplicate["left"]) == duplicate_session
        deferred = json.loads(cli("session", "close", "--target", duplicate_session, "--undoable", "--force"))
        assert deferred["undoable"]
        until(lambda: not shown(f"tab-{duplicate['id']}"))
        window.command("key cmd-shift-p")
        until(palette)
        window.command("type Reopen Closed Tab")
        window.command("key enter")
        until(lambda: any(element["focused"] for element in pane(duplicate["left"])))
        assert session_for(duplicate["left"]) == duplicate_session
        checked.append("palette reopens an undoable close with the same terminal surface and session")

        cli("session", "close", "--target", duplicate_session, "--force")
        until(lambda: not shown(f"tab-{duplicate['id']}"))
        window.command("key cmd-shift-p")
        until(palette)
        window.command("type Reopen Recent Item")
        window.command("key enter")
        until(lambda: any(element["focused"] for element in pane(duplicate["left"])))
        assert session_for(duplicate["left"]) not in (None, duplicate_session)
        checked.append("palette reopens the latest closed layout with a fresh terminal session")
        live = session_for(duplicate["left"])
        window.command("key cmd-d")
        right = until(lambda: next((t["right"] for t in workspace(a)["tabs"] if t["id"] == duplicate["id"]), None))
        until(lambda: any(element["focused"] for element in pane(right)))
        peer = session_for(right)
        window.command("key cmd-alt-left")
        until(lambda: any(element["focused"] for element in pane(duplicate["left"])))
        window.command("key cmd-alt-right")
        until(lambda: any(element["focused"] for element in pane(right)))
        window.command("key cmd-alt-w")
        until(lambda: not shown(f"tab-{duplicate['id']}"))
        window.command("key cmd-shift-t")
        until(lambda: any(element["focused"] for element in pane(right)))
        assert session_for(right) == peer and session_for(duplicate["left"]) == live
        window.command("key cmd-w")
        until(lambda: not pane(right) and any(e["focused"] for e in pane(duplicate["left"])))
        assert session_for(duplicate["left"]) == live
        checked.append("keyboard focus, whole split undo and closing just the focused pane")
        window.command("key cmd-w")
        until(lambda: not shown(f"tab-{duplicate['id']}"))
        until(lambda: not tree().get("undoable_close"), timeout=16)
        window.command("key cmd-shift-t")
        until(lambda: any(element["focused"] for element in pane(duplicate["left"])))
        fresh = session_for(duplicate["left"])
        assert fresh not in (None, live)
        assert Path(next(i["cwd"] for i in wire.request("list")["value"] if i["id"] == fresh)).samefile(saved)
        checked.append("after expiry Shift-Command-T opens a new shell in the saved folder")
        print(json.dumps({"passed": True, "artifacts": str(root), "split_ratio": resized,
                          "session": session, "same_pid": pid, "checks": checked}, indent=2))
    except Exception:
        if window is not None and window.process.poll() is None:
            window.command("screenshot " + str(root / "failed.png"))
        raise
    finally:
        if window is not None:
            window.disconnect()
        if wire is not None:
            wire.close()
        if server.poll() is None:
            server.terminate()
            server.wait(timeout=8)


if __name__ == "__main__":
    main()
