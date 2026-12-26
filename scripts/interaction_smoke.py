#!/usr/bin/env python3
"""Exercise native Tuty interactions. Use --titlebar for visible macOS Fill checks."""
import json
import os
from pathlib import Path
import re
import shlex
import subprocess
import sys
import tempfile

from smoke import AppProcess, BIN, Wire, Window, until


class UI(Window):
    def find(self, selector):
        return self.command("find " + selector)["elements"]

    def by_id(self, name):
        return self.find("id:" + name)

    def click(self, name, options=""):
        self.command(f"click id:{name} {options}")

    def menu(self):
        return {e["label"]: e for e in self.find("role:menuitem")}

    def choose(self, label):
        assert not until(lambda: self.menu().get(label))["disabled"]
        self.command(f'click role:menuitem label:"{label}"')
        until(lambda: not self.menu())

    def escape(self):
        self.command("key escape")

    def frame(self):
        self.command("frame 3")

    def shot(self, name):
        self.frame()
        self.command(f"screenshot {self.path.parent}/{name}.png")

    def check_sidebar_header(self, padding=8):
        terminal = self.by_id("terminal")[0]["bounds"]
        title = self.by_id("title-drag")[0]["bounds"]
        button = self.by_id("toggle-sidebar")[0]
        icon = button["bounds"]
        assert icon["y"] + icon["height"] / 2 == title["y"] + title["height"] / 2
        assert icon["y"] + icon["height"] <= terminal["y"]
        if self.by_id("sidebar-divider"):
            assert button["label"] == "Hide Sidebar"
            assert icon["x"] + icon["width"] == terminal["x"] - 8
            assert title["x"] == terminal["x"] + padding
        else:
            assert button["label"] == "Show Sidebar"
            assert terminal["x"] == 0
            assert icon["x"] == 78  # Reserve the macOS window controls.
            assert title["x"] == icon["x"] + icon["width"] + 8

    def ready(self, surface):
        return not self.by_id("switching-terminal") and any(
            e["label"] == "Terminal ready" and e["focused"]
            for e in self.find(f"id:terminal within=pane-{surface}")
        )

    def switch_tab(self, tab, surface):
        bounds = self.by_id("terminal")[0]["bounds"]
        self.click("tab-" + tab)

        def fixed_bounds():
            # A temporary connection header used to displace the entire grid.
            for terminal in self.by_id("terminal"):
                assert terminal["bounds"] == bounds, terminal
            return self.ready(surface)

        until(fixed_bounds)

    def hover(self, name, text):
        self.command("move id:" + name)
        self.command("wait 120")
        assert not self.by_id("hint-content"), name
        until(lambda: any(text in e["label"] for e in self.by_id("hint-content")))

    def check_input(self, surface, session, name):
        until(lambda: self.ready(surface))
        marker = self.path.parent / name
        self.type('printf %s "$TUTY_SESSION_ID" > ' + shlex.quote(str(marker)))
        observed = until(lambda: marker.read_text() if marker.exists() else None)
        assert observed == session, (name, observed, session)


def terminal_keys(ui, root):
    """Read through a final marker to catch duplicated or missing key events."""
    client = root / "keys.py"
    client.write_text(r"""import os, signal, termios, tty
before = termios.tcgetattr(0)
try:
    tty.setraw(0)
    signal.alarm(12)
    os.write(1, b"\033]0;Keys ready\007")
    data = b""
    while not data.endswith(b"!"):
        chunk = os.read(0, 128)
        if not chunk:
            break
        data += chunk
    with open("keys.data", "wb") as out:
        out.write(data)
finally:
    termios.tcsetattr(0, termios.TCSANOW, before)
    os.write(1, b"\033]0;Keys finished\007")
""")
    ui.type(shlex.join([sys.executable, str(client)]))
    until(lambda: ui.status() == "Keys ready")
    for key in "shift-tab tab ctrl-c ctrl-d escape enter up f1".split():
        ui.command("key " + key)
    ui.command("type !")
    until(lambda: ui.status() == "Keys finished")
    data = (root / "Orchard" / "keys.data").read_bytes()
    assert data == b"\x1b[Z\t\x03\x04\x1b\r\x1b[A\x1bOP!", data


def mouse_reporting(ui, root):
    """Use a real PTY mouse client. Never read or replace the system clipboard."""
    client = root / "mouse.py"
    client.write_text(r"""import os, termios, tty
before = termios.tcgetattr(0)
try:
    tty.setraw(0)
    os.write(1, b"\033[?1000h\033[?1006h\033]0;Mouse mode\007")
    data = b""
    while b"m" not in data:
        chunk = os.read(0, 128)
        if not chunk:
            break
        data += chunk
    with open("mouse.data", "wb") as stream:
        stream.write(data)
finally:
    os.write(1, b"\033[?1006l\033[?1000l\033]0;Mouse finished\007")
    termios.tcsetattr(0, termios.TCSANOW, before)
""")
    ui.type(shlex.join([sys.executable, str(client)]))
    until(lambda: ui.status() == "Mouse mode")
    ui.command("click 237 143 right mods=shift")
    until(lambda: ui.menu().get("Select Visible Text"))
    ui.escape()
    until(lambda: not ui.menu())
    ui.command("click 237 143 right")
    until(lambda: ui.status() == "Mouse finished")
    assert not ui.menu()
    data = (root / "Orchard" / "mouse.data").read_bytes()
    assert re.fullmatch(rb"\x1b\[<2;(\d+;\d+)M\x1b\[<2;\1m", data), data


def titlebar_smoke():
    action = subprocess.run(
        ["defaults", "read", "-g", "AppleActionOnDoubleClick"],
        capture_output=True, text=True,
    ).stdout.strip()
    if action != "Fill":
        print("Skipped title bar geometry check: macOS title bar action is not Fill")
        return

    # Fill can keep a window tiled across subsequent resize requests.
    for region in ("title", "leading", "collapsed"):
        with tempfile.TemporaryDirectory(prefix="tuty-titlebar-", dir="/tmp") as directory:
            ui = UI(Path(directory), None, foreground=True)
            try:
                def window_size():
                    window = next(w for w in ui.command("windows")["windows"] if w["target"])
                    return window["width"], window["height"]

                until(lambda: ui.by_id("sidebar-divider"))
                ui.command("resize 700 400")
                until(lambda: window_size() == (700, 400))
                target = "id:title-drag"
                if region == "leading":
                    button = ui.by_id("toggle-sidebar")[0]["bounds"]
                    x = int(button["x"] - 12)
                    y = int(button["y"] + button["height"] / 2)
                    target = f"{x} {y}"
                if region == "collapsed":
                    ui.click("toggle-sidebar")
                    until(lambda: not ui.by_id("sidebar-divider"))
                    ui.click("title-drag", "right")
                    until(lambda: "Command Palette" in ui.menu())
                    ui.escape()
                    until(lambda: not ui.menu())

                ui.command(f"click {target}")
                ui.frame()
                assert window_size() == (700, 400), target
                ui.command(f"click {target} count=2")

                def filled():
                    width, height = window_size()
                    return width > 700 and height > 400

                until(filled)
            finally:
                ui.close(force=True)
    print("Title bar Fill passed in both drag regions and with the sidebar hidden")


def main():
    root = Path(tempfile.mkdtemp(prefix="tuty-interactions-", dir="/tmp"))
    print(f"Interaction artifacts: {root}", flush=True)
    if "--light" in sys.argv:
        (root / "settings.toml").write_text('[appearance]\ntheme = "light"\n')
    legacy = root / "codex/hooks.json"
    legacy.parent.mkdir()
    command = """[ -n "$TUTY_SESSION_ID" ] && [ -n "$TUTY_SOCKET" ] && '/old/tuty' agent codex-status >/dev/null 2>&1 || true"""
    legacy.write_text(json.dumps({"hooks":{"Stop":[{"hooks":[{"type":"command","command":command}]}]}}))
    server = AppProcess(root / "control.sock",
                              env=dict(os.environ, SHELL="/bin/sh", CODEX_HOME=str(root / "codex")))
    wire = ui = None
    checks = []
    try:
        until((root / "control.sock").exists)
        wire = Wire(root / "control.sock")

        def tree():
            return wire.request("tree", {"revision": None})["value"]

        def layout(action, **args):
            return wire.request("layout", dict(action=action, **args))["value"]

        def project(name):
            path = root / name
            path.mkdir()
            return layout("create_workspace", root=str(path))["tree"]["active"]

        def workspace(id):
            return next(w for w in tree()["tree"]["workspaces"] if w["id"] == id)

        def launch(name, placement="tab"):
            return wire.request("launch", dict(
                workspace=alpha, name=name, placement=dict(placement=placement),
                program="/bin/sh", args=[],
            ))["value"]

        def session(surface):
            return next(s["session"] for s in tree()["surfaces"] if s["id"] == surface)

        def state(session_id):
            return next(s["status"]["state"] for s in wire.request("list")["value"]
                        if s["id"] == session_id)

        def busy(marker):
            ui.type(f"sh -c 'touch {marker}; exec sleep 45'")
            until((root / "Orchard" / marker).exists)

        def first():
            return workspace(alpha)["tabs"][0]

        alpha, beta = project("Orchard"), project("Juniper")
        left = launch("Build")["surface"]
        build = first()["id"]
        long_name = "Requirements and package checks · 世界"
        other = launch(long_name)["surface"]
        other_session = session(other)
        second = workspace(alpha)["active_tab"]
        for surface, update in [
            (left, dict(kind="notification", text="Changes ready for review")),
            (other, dict(kind="status", text="Running unit tests")),
            (other, dict(kind="progress", progress=dict(state="normal", percent=65))),
        ]:
            wire.request("activity", dict(id=session(surface), update=update))
        layout("focus", surface=left)
        ui = UI(root, None)
        until(lambda: ui.ready(left))
        ui.check_sidebar_header()
        temporary = project("Temporary")
        until(lambda: workspace(temporary)["tabs"])
        temporary_surface = workspace(temporary)["tabs"][0]["left"]
        until(lambda: ui.ready(temporary_surface))
        ui.type("sh -c 'touch running; exec sleep 45'")
        until((root / "Temporary" / "running").exists)
        layout("focus", surface=left)
        until(lambda: ui.ready(left))
        for confirm in [False, True]:
            ui.click(f"workspace-{temporary}", "right")
            ui.choose("Close Workspace")
            until(lambda: ui.by_id("cancel-close") and ui.by_id("cancel-close")[0]["focused"])
            if confirm:
                ui.click("confirm-close")
                until(lambda: all(w["id"] != temporary for w in tree()["tree"]["workspaces"]))
            else:
                ui.escape()
                until(lambda: not ui.by_id("confirm-close"))
                assert state(session(temporary_surface)) == "running"
            assert tree()["tree"]["active"] == alpha
            until(lambda: ui.ready(left))
        checks.append("closing an inactive workspace checks its jobs and leaves the active terminal intact")
        ui.hover("toggle-sidebar", "Hide Sidebar  ⌃⌘S")
        assert not ui.by_id("new-terminal")
        ui.command("move id:workspace-" + alpha)
        assert ui.by_id("new-tab-" + alpha) and ui.by_id("new-tab")
        ui.switch_tab(second, other)
        ui.switch_tab(build, left)
        checks.append("cold and cached tab switches hold the terminal bounds steady")
        ui.type(r"stty -echo; printf '\033[2J\033[H\033[32mPASS\033[0m  Build succeeded\n      42 checks in 1.7s\n\n'")
        ui.hover("split-right", "⌘D")
        ui.hover(f"tab-{second}", long_name)
        ui.shot("title-hint")
        assert "65%" in ui.by_id(f"activity-{other}")[0]["label"]
        ui.click(f"tab-{second}", "right")
        until(lambda: "Rename Tab…" in ui.menu())
        assert not ui.by_id("hint-content")
        assert ui.by_id(f"tab-{build}")[0]["selected"]
        ui.shot("tab-menu")
        ui.choose("Rename Tab…")
        until(lambda: ui.by_id("rename-field"))
        ui.type("Test suite")
        until(lambda: workspace(alpha)["tabs"][1]["name"] == "Test suite")
        ui.check_input(left, session(left), "after-rename")
        checks.append("each hint waits, a menu clears it and rename targets the inactive tab")

        ui.click(f"workspace-{beta}", "right")
        ui.shot("project-menu")
        ui.choose("Rename Workspace…")
        ui.type("Documentation")
        until(lambda: workspace(beta)["name"] == "Documentation")
        assert tree()["tree"]["active"] == alpha
        ui.click(f"tab-{second}", "count=2")
        until(lambda: ui.by_id("rename-field"))
        ui.command("type Discard")
        ui.escape()
        ui.check_input(other, session(other), "after-cancel")
        assert workspace(alpha)["tabs"][1]["name"] == "Test suite"
        ui.click(f"tab-{build}")
        until(lambda: ui.ready(left))
        checks.append("workspace rename preserves selection, double-click and Escape leave the tab name intact")

        ui.command("key cmd-,")
        until(lambda: any(e["focused"] and e["selected"] for e in ui.by_id("General")))
        ui.shot("settings-general")
        ui.command("key down")
        until(lambda: any(e["focused"] and e["selected"] for e in ui.by_id("Appearance")))
        ui.command("key right")
        until(lambda: ui.by_id('"section-Sidebar and panes"'))
        ui.click('"section-Sidebar and panes"')
        assert ui.by_id("sidebar-font-increase") and not ui.by_id("theme-dark")
        ui.command("key left")
        until(lambda: ui.by_id("theme-dark"))
        for mode in ("light", "dark"):
            ui.click("theme-" + mode)
            until(lambda: ui.by_id("theme-" + mode)[0]["selected"])
            ui.shot("settings-" + mode)
        ui.click("theme-light" if "--light" in sys.argv else "theme-dark")
        ui.command("key cmd-f")
        ui.command("type monospaced")
        until(lambda: ui.by_id("terminal-font") and not ui.by_id("terminal-size-increase"))
        ui.shot("settings-search")
        ui.command("key cmd-a")
        ui.command("type no-such-preference")
        until(lambda: ui.by_id("settings-empty"))
        ui.shot("settings-empty")
        ui.command("key cmd-a")
        ui.command("type font")
        until(lambda: ui.by_id("Terminal") and ui.by_id("Appearance"))
        current = ui.by_id("Terminal")[0]["selected"]
        ui.command("key down")
        until(lambda: ui.by_id("Terminal")[0]["selected"] != current)
        ui.command("key enter")
        until(lambda: any(e["focused"] and e["selected"] for name in ("Appearance", "Terminal", "Keybindings")
                          for e in ui.by_id(name)))
        ui.command("key cmd-f")
        ui.command("key cmd-a")
        ui.command("key backspace")
        until(lambda: ui.by_id("General"))
        ui.click("General")
        until(lambda: ui.by_id("help-click-workspace-row-to-expand"))
        ui.shot("setting-hint")
        before = {e["label"]: e["checked"] for e in ui.find("role:switch")}
        ui.click("help-click-workspace-row-to-expand")
        after = {e["label"]: e["checked"] for e in ui.find("role:switch")}
        assert after == {**before, "Click workspace row to expand": True}
        until(lambda: (root / "settings.toml").exists() and
              "click_to_expand = true" in (root / "settings.toml").read_text())
        ui.command("resize 320 520")
        ui.click("settings-sections")
        ui.shot("compact-navigation")
        for page in ("General", "Interface", "Appearance"):
            bounds = ui.by_id(page)[0]["bounds"]
            assert 0 <= bounds["x"] < bounds["x"] + bounds["width"] <= 320
        ui.click("Interface")
        until(lambda: ui.by_id("help-sidebar-toggle"))
        ui.shot("compact-settings")
        ui.command("key cmd-f")
        ui.command("type blink")
        until(lambda: ui.by_id("help-blink-cursor"))
        ui.command("key enter")
        assert ui.by_id("help-blink-cursor")
        ui.shot("compact-search")
        blink = next(e for e in ui.find("role:switch") if e["label"] == "Blink cursor")
        assert blink["focused"]
        ui.command("key space")
        until(lambda: ui.find("role:switch")[0]["checked"] != blink["checked"])
        ui.command("key space")
        until(lambda: ui.find("role:switch")[0]["checked"] == blink["checked"])
        ui.click("done-appearance")
        until(lambda: ui.ready(left))
        ui.command("resize 1000 700")
        ui.command("key cmd-,")
        until(lambda: ui.by_id("General"))
        ui.escape()
        until(lambda: ui.ready(left))
        ui.click(f"workspace-{alpha}", "count=2")
        until(lambda: ui.by_id("rename-field"))
        ui.command("wait 450")
        assert ui.by_id(f"tab-{build}")
        ui.escape()
        ui.click(f"workspace-{alpha}")
        until(lambda: not ui.by_id(f"tab-{build}"))
        ui.click(f"expand-{alpha}")
        ui.command("click 108 403")
        ui.check_input(left, session(left), "after-disclosure")
        checks.append("settings search, keyboard navigation, both themes, focus, label toggling, compact navigation and disambiguated workspace clicks")

        layout("use_terminal_title", tab=build)
        ui.type(r"printf '\033]7501;state=idle:app=codex\007\033]0;⠋ tuty\007'")
        until(lambda: ui.by_id("tab-"+build)[0]["label"] == "tuty")
        ui.shot("codex-idle-title")
        layout("rename_tab", tab=build, name="⠋ Build")
        until(lambda: ui.by_id("tab-"+build)[0]["label"] == "⠋ Build")
        layout("rename_tab", tab=build, name="Build")
        checks.append("idle Codex startup spinner removed only from automatic titles")

        ui.click("new-tab")
        until(lambda: "Split Right" in ui.menu())
        assert "New Terminal Tab" in ui.menu()
        ui.shot("new-terminal-menu")
        ui.choose("Split Right")
        right = until(lambda: first()["right"])
        until(lambda: ui.ready(right))
        ui.command("key cmd-,")
        until(lambda: ui.by_id("Agents"))
        ui.click("Agents")
        until(lambda: ui.by_id("codex-Remove"))
        ui.shot("agents")
        shell_env = dict(os.environ, TUTY_SESSION_ID=session(left))
        shell_env.pop("CODEX_THREAD_ID", None)
        current = json.loads(subprocess.check_output(
            [BIN / "tuty", "--socket", root / "control.sock", "session", "current", "--json"], env=shell_env))
        assert current == dict(session_id=session(left), surface_id=left, workspace_id=alpha,
                               tab_id=build, source="environment"), current
        ui.click("codex-Remove")
        until(lambda: not ui.by_id("codex-Remove"))
        assert json.loads(legacy.read_text())["hooks"] == {}
        ui.click('"section-Status colors"')
        ui.shot("agent-colors")
        working_color = f"agent-0-{0x508ac9}"
        ui.frame()
        until(lambda: ui.by_id(working_color))
        ui.click("agent-0-Hidden")
        until(lambda: not ui.by_id(working_color))
        ui.escape()
        until(lambda: ui.ready(right))

        def report(surface, state):
            command = rf"printf '\033]7501;state={state}:app=codex\007'"
            subprocess.run([BIN / "tuty", "--socket", root / "control.sock", "session", "type", command,
                            "--id", session(surface), "--enter"], check=True, timeout=5)

        def check_agent_bounds(stacked=False):
            a, b = [ui.by_id("agent-"+pane)[0]["bounds"] for pane in (left, right)]
            width, height = (16, 8) if stacked else (8, 16)
            assert all((box["width"], box["height"]) == (width, height) for box in (a, b)), (a, b)
            assert (b["x"] - a["x"], b["y"] - a["y"]) == ((0, 8) if stacked else (8, 0)), (a, b)
            return a["x"]

        icon_x = check_agent_bounds()
        report(left, "working")
        report(right, "working")
        report(right, "done")
        until(lambda: "Completed" in ui.by_id("agent-"+right)[0]["label"])
        assert "Working" not in ui.by_id("agent-"+left)[0]["label"]
        assert check_agent_bounds() == icon_x
        ui.shot("agent-hidden")
        ui.command("key cmd-,")
        until(lambda: ui.by_id("Agents"))
        ui.click("Agents")
        ui.click('"section-Status colors"')
        ui.frame()
        until(lambda: ui.by_id("agent-0-Neutral"))
        ui.click("agent-0-Neutral")
        ui.escape()
        report(left, "invalid")
        until(lambda: ui.by_id("agent-"+right) and "Completed" in ui.by_id("agent-"+right)[0]["label"] and ui.by_id("agent-"+left))
        assert "Working" in ui.by_id("agent-"+left)[0]["label"]
        assert "Completed" in ui.by_id("agent-"+right)[0]["label"]
        ui.shot("agent-split")
        assert check_agent_bounds() == icon_x

        def agent_hint():
            return [e["label"] for e in ui.by_id("hint-content")]

        def current_hint():
            return "\n".join(ui.by_id("agent-"+pane)[0]["label"] for pane in (left, right))

        def check_hint():
            # A pending hover can resurrect a stale tooltip after the 500 ms delay.
            for command in ("frame 3", "wait 650"):
                ui.command(command)
                shown = agent_hint()
                assert not shown or shown == [current_hint()], (shown, current_hint())

        def hover_agent(pane):
            ui.command("move id:toggle-sidebar")
            ui.command("move id:agent-"+pane)
            until(lambda: agent_hint() == [current_hint()])

        hover_agent(left)
        ui.click("agent-"+left)
        until(lambda: ui.ready(left))
        ui.click("agent-"+right)
        until(lambda: ui.ready(right) and "Idle" in ui.by_id("agent-"+right)[0]["label"])
        check_hint()

        def cli(*args):
            subprocess.run([BIN / "tuty", "--socket", root / "control.sock", *args],
                           stdout=subprocess.DEVNULL, check=True, timeout=5)

        def activity_contains(surface, text):
            return any(text in item["label"] for item in ui.by_id("activity-"+surface))

        cli("session", "type", r"printf '\033]9;4;1;38\007'", "--id", session(left), "--enter")
        until(lambda: activity_contains(left, "38%"))
        cli("session", "progress", "pause", "--id", session(left))
        cli("session", "progress", "error", "72", "--id", session(right))
        until(lambda: activity_contains(left, "Paused 38%") and activity_contains(right, "Error 72%"))
        ui.shot("progress-split")
        cli("session", "progress", "indeterminate", "--id", session(right))
        until(lambda: activity_contains(right, "In progress"))
        ui.shot("progress-indeterminate")
        cli("session", "progress", "clear", "--id", session(right))
        cli("session", "progress", "--id", session(left))
        until(lambda: not ui.by_id("activity-"+right) and not activity_contains(left, "38%"))
        checks.append("OSC and CLI progress, independent split states and explicit clear")
        hover_agent(right)
        report(right, "clear")
        cli("session", "agent-status", "failed", "--id", session(right))
        until(lambda: "Failed" in ui.by_id("agent-"+right)[0]["label"])
        check_hint()
        hover_agent(left)
        cli("session", "split", "visibility", "on", "--target", session(left), "--axis", "horizontal")
        until(lambda: ui.by_id("agent-"+right) and "Bottom" in ui.by_id("agent-"+right)[0]["label"])
        assert check_agent_bounds(stacked=True) == icon_x
        check_hint()
        hover_agent(right)
        ui.shot("agents-stacked")
        ui.click("agent-"+left)
        until(lambda: ui.ready(left))
        ui.click("agent-"+right)
        until(lambda: ui.ready(right))
        cli("session", "split", "visibility", "off", "--target", session(left))
        ui.click("tab-"+second)
        until(lambda: ui.ready(other))
        cli("session", "type", "echo; echo 'Press enter to confirm'", "--id", session(left), "--enter")
        report(left, "blocked:kind=permission")
        until(lambda: "Waiting for input" in ui.by_id("agent-"+left)[0]["label"])
        assert check_agent_bounds(stacked=True) == icon_x
        ui.shot("agents-waiting")
        assert first()["focus"] == right
        ui.click("tab-"+build)
        ui.check_input(right, session(right), "waiting-sibling")
        assert first()["split_hidden"] and first()["focus"] == right
        ui.click("agent-"+left)
        until(lambda: ui.ready(left))
        assert first()["split_hidden"]
        cli("session", "split", "visibility", "on", "--target", session(left), "--axis", "vertical")
        cli("session", "agent-status", "idle", "--id", session(right))
        cli("session", "focus", "right", "--target", session(left))
        until(lambda: ui.ready(right))
        report(left, "idle")
        until(lambda: "Idle" in ui.by_id("agent-"+left)[0]["label"])
        assert check_agent_bounds() == icon_x
        checks.append("Codex hook cleanup, independent OSC indicators, invalid state rejection and pane focus")
        ui.hover("switch-pane", "Switch to Left Pane")
        ui.shot("split")
        ui.command("click 290 160 right")
        until(lambda: "Select Visible Text" in ui.menu())
        ui.shot("pane-menu")
        ui.escape()
        ui.check_input(right, session(right), "dismiss-inactive")
        assert first()["focus"] == right
        ui.command("click 270 120")
        until(lambda: first()["focus"] == left)
        ui.type(r"printf '\033[3J\033[2J\033[H\033[32mPASS\033[0m  Build succeeded\n      42 checks in 1.7s\n\n'")
        until(lambda: wire.request(
            "session_text", {"id": session(left), "scroll_offset": 0}
        )["value"].startswith("PASS"))
        ui.command("wait 100")
        ui.command("key shift-f10")
        assert until(lambda: ui.menu().get("Copy"))["disabled"]
        ui.escape()
        ui.command("click 246 49 count=2")
        ui.shot("word")
        ui.command("click 282 135 right")
        assert not until(lambda: ui.menu().get("Copy"))["disabled"]
        ui.command("click 830 140")
        until(lambda: not ui.menu())
        ui.check_input(left, session(left), "after-outside-click")
        ui.command("click 246 49 count=3")
        ui.shot("line")
        ui.command("key cmd-a")
        ui.command("click 415 255 right")
        assert not until(lambda: ui.menu().get("Copy"))["disabled"]
        ui.shot("select-visible")
        layout("focus", surface=right)
        until(lambda: not ui.menu())
        ui.check_input(right, session(right), "after-external-selection")
        checks.append("local selection, menu dismissal, external navigation and the actual PTY input target")

        ui.click("split-divider")
        assert first()["ratio"] == 500
        ui.command("down id:split-divider")
        ui.command("move 728 290")
        until(lambda: ui.by_id("split-divider")[0]["bounds"]["x"] > 710)
        ui.escape()
        ui.command("up 728 290")
        assert first()["ratio"] == 500
        ui.check_input(right, session(right), "after-cancel-split")
        ui.command("drag id:split-divider to 745 302 duration=200")
        until(lambda: first()["ratio"] != 500)
        until(lambda: ui.by_id("split-divider")[0]["bounds"]["x"] > 730)
        ui.click("split-divider", "count=2")
        until(lambda: first()["ratio"] == 500)
        ui.command("down id:sidebar-divider")
        ui.command("move 422 300")
        until(lambda: ui.by_id("terminal")[0]["bounds"]["x"] > 400)
        ui.check_sidebar_header()
        ui.escape()
        ui.command("up 422 300")
        until(lambda: ui.by_id("terminal")[0]["bounds"]["x"] == 220)
        ui.check_input(right, session(right), "after-cancel-sidebar")
        checks.append("both dividers cancel cleanly, a click preserves the split and a double-click balances it")

        ui.command("drag id:sidebar-divider to 329 280 duration=200")
        width = until(lambda: (x := ui.by_id("terminal")[0]["bounds"]["x"]) > 320 and x)
        ui.check_sidebar_header()
        ui.command("drag id:sidebar-divider to 25 280 duration=200")
        until(lambda: not ui.by_id("sidebar-divider"))
        ui.check_sidebar_header()
        ui.shot("collapsed")
        ui.hover("toggle-sidebar", "Show Sidebar  ⌃⌘S")
        ui.click("toggle-sidebar")
        until(lambda: ui.by_id("terminal")[0]["bounds"]["x"] == width)
        ui.check_sidebar_header()
        ui.hover("sidebar-divider", "Drag to resize")
        assert "Double-click" not in ui.by_id("hint-content")[0]["label"]
        ui.click("sidebar-divider", "count=2")
        ui.frame()
        assert ui.by_id("terminal")[0]["bounds"]["x"] == width
        ui.click("toggle-sidebar")
        until(lambda: not ui.by_id("sidebar-divider"))
        ui.check_sidebar_header()
        ui.command("key cmd-ctrl-s")
        until(lambda: ui.by_id("terminal")[0]["bounds"]["x"] == width)
        ui.check_sidebar_header()
        ui.command("drag id:sidebar-divider to 217 280 duration=200")
        ui.check_input(right, session(right), "after-toggle")
        checks.append("the sidebar button and title follow the divider, double-click preserves width and focus")

        ui.command("resize 700 395")
        for index in range(12):
            launch(f"Compiler {index:02} · build and test")
        last = workspace(alpha)["active_tab"]
        until(lambda: any(e["visible"] and e["selected"] for e in ui.by_id(f"tab-{last}")))
        ui.command("key cmd-shift-]")
        until(lambda: ui.ready(right))
        assert ui.by_id(f"workspace-{alpha}")[0]["visible"]
        ui.command("key cmd-shift-p")
        until(lambda: ui.by_id("command-palette"))
        ui.command("key up")
        ui.frame()
        options = ui.find("role:listboxoption")
        assert len(options) > 10 and options[-1]["selected"] and options[-1]["visible"]
        ui.command("type Compiler")
        until(lambda: len(ui.find("role:listboxoption")) == 12)
        ui.shot("search")
        ui.command("click 350 381")
        ui.check_input(right, session(right), "after-palette")
        checks.append("crowded sidebar and palette scroll the active result into view without changing focus")

        ui.command("key cmd-alt-e")
        until(lambda: ui.by_id("return-to-workspace") and ui.by_id("project-editor"))
        ui.command("resize 420 390")
        ui.shot("fullscreen-editor")
        ui.click("return-to-workspace")
        ui.command("resize 1000 700")
        ui.check_input(right, session(right), "after-editor")
        checks.append("fullscreen editor returns to the same split")

        ui.click(f"tab-{build}", "right")
        ui.choose("Dismiss Left Notification")
        until(lambda: not ui.by_id("activity-" + left))
        ui.click(f"tab-{second}", "middle")
        until(lambda: not ui.by_id(f"tab-{second}"))
        assert state(other_session) == "running"
        until(lambda: state(other_session) == "exited", timeout=16)
        assert not ui.by_id("confirm-close")
        ui.command("scroll 96 304 0 -500 line")
        ui.frame()
        ui.click(f"tab-{last}", "right")
        until(lambda: ui.menu())
        layout("close_tab", workspace=alpha, tab=last)
        until(lambda: not ui.menu())
        ui.check_input(right, session(right), "after-target-removed")
        checks.append("per-pane notifications, middle-click stop of an idle shell and removal of an open menu's target")

        old = session(right)
        ui.type("exit 7")
        until(lambda: ui.by_id("restart-" + right))
        ui.shot("exit")
        ui.command("click 746 195 right")
        assert until(lambda: ui.menu().get("Paste"))["disabled"]
        assert "Terminate Session…" not in ui.menu()
        ui.choose("Restart Shell")
        until(lambda: session(right) != old)
        ui.check_input(right, session(right), "after-restart")
        ui.click("dismiss-restore-" + right)
        ui.type("seq 1 400")
        until(lambda: "400" in wire.request(
            "session_text", {"id": session(right), "scroll_offset": 0}
        )["value"].splitlines())
        ui.command("wait 100")
        ui.command("scroll 792 308 0 15 line")
        until(lambda: ui.by_id("scroll-bottom"))
        ui.click("scroll-bottom")
        until(lambda: not ui.by_id("scroll-bottom"))
        ui.check_input(right, session(right), "after-history")
        checks.append("exit, restart with a fresh session and return to live output")

        left_id, right_id = session(left), session(right)
        busy("running")
        ui.command("scroll 96 304 0 500 line")
        ui.command(f"move id:tab-{build}")
        ui.hover(f"close-tab-{build}", "stop both sessions")
        ui.click(f"close-tab-{build}")
        until(lambda: ui.by_id("cancel-close") and ui.by_id("cancel-close")[0]["focused"])
        ui.shot("confirm-tab")
        ui.command("key enter")
        until(lambda: ui.ready(right))
        assert session(left) == left_id and session(right) == right_id
        assert state(left_id) == state(right_id) == "running"
        ui.click(f"tab-{build}", "right")
        ui.choose("Close Tab")
        until(lambda: ui.by_id("confirm-close"))
        ui.escape()
        until(lambda: ui.ready(right))
        ui.command("click 740 305 right")
        ui.choose("Close Pane")
        until(lambda: ui.by_id("confirm-close"))
        ui.shot("confirm-pane")
        ui.click("confirm-close")
        until(lambda: ui.ready(left) and state(right_id) == "exited")
        assert first()["right"] is None
        ui.check_input(left, left_id, "surviving-pane")
        checks.append("one active process protects a split, Return and Escape cancel, Close Pane preserves the other shell")

        ui.command("key cmd-d")
        right = until(lambda: first()["right"])
        until(lambda: ui.ready(right))
        right_id = session(right)
        busy("running-again")
        ui.command("key cmd-shift-p")
        until(lambda: ui.by_id("command-palette"))
        ui.type("close tab")
        until(lambda: ui.by_id("confirm-close"))
        ui.click("confirm-close")
        until(lambda: not ui.by_id(f"tab-{build}") and state(left_id) == state(right_id) == "exited", timeout=16)
        survivor = first()["left"]
        saved = session(survivor)
        until(lambda: ui.ready(survivor))
        ui.close(force=True)
        (root / "settings.toml").write_text("[terminal]\npadding = 24\n")
        ui = UI(root, None)
        ui.check_input(survivor, saved, "after-gui-restart")
        ui.check_sidebar_header(padding=24)
        assert not ui.by_id(f"tab-{build}")
        checks.append("palette close stops both sessions, restarting the GUI restores only the remaining tabs")

        ui.command("resize 700 335")
        for index in range(16):
            bottom = project(f"Scroll project {index:02}")
        wire.request("launch", {
            "workspace": bottom, "placement": {"placement": "tab"},
            "program": "/usr/bin/true", "args": [],
        })
        bottom_tab = workspace(bottom)["active_tab"]
        selected = workspace(alpha)["tabs"][-1]["id"]
        layout("activate_tab", workspace=alpha, tab=selected)
        until(lambda: any(e["visible"] and e["selected"] for e in ui.by_id(f"tab-{selected}")))

        def row_visible(id):
            return any(e["visible"] for e in ui.by_id(f"workspace-{id}"))

        def bottom_visible():
            ui.command("scroll 96 250 0 -500 line")
            until(lambda: row_visible(bottom) and not row_visible(alpha))

        bottom_visible()
        layout("set_sidebar_collapsed", collapsed=True)
        until(lambda: row_visible(alpha))
        layout("set_workspace_collapsed", workspace=bottom, collapsed=False)
        until(lambda: ui.by_id(f"tab-{bottom_tab}"))
        bottom_visible()
        ui.click(f"expand-{bottom}")
        until(lambda: not ui.by_id(f"tab-{bottom_tab}"))
        ui.frame()
        assert row_visible(bottom) and not row_visible(alpha), "single-project collapse scrolled the sidebar"

        revision = tree()["tree"]["revision"]
        layout("set_sidebar_collapsed", collapsed=True)
        until(lambda: row_visible(alpha))
        assert tree()["tree"]["revision"] == revision, "repeated collapse wrote a new layout"

        layout("set_workspace_collapsed", workspace=bottom, collapsed=False)
        until(lambda: ui.by_id(f"tab-{bottom_tab}"))
        bottom_visible()
        layout("set_sidebar_collapsed", collapsed=True)
        until(lambda: row_visible(alpha) and not ui.by_id(f"tab-{bottom_tab}"))
        assert workspace(alpha)["active_tab"] == selected
        checks.append("sidebar collapse scrolls the active project row, including on an idempotent request")

        ui.close(force=True)
        dedicated = launch("Session diagnostics")["session"]["id"]
        ui = UI(root, dedicated)
        until(lambda: ui.status() == "Terminal")
        terminal_keys(ui, root)
        checks.append("terminal navigation and control keys reach the PTY exactly once")
        mouse_reporting(ui, root)
        checks.append("Shift opens the local menu and a TUI receives exactly one right press and release")
        ui.type(r"printf '\033]0;Continuous integration / debug output with a very long title\007'")
        until(lambda: "Continuous integration" in (ui.status() or ""))
        ui.command("resize 420 300")
        ui.shot("compact-session")
        for button in ("new", "reconnect", "terminate"):
            bounds = ui.by_id(button)[0]["bounds"]
            assert 0 <= bounds["x"] < bounds["x"] + bounds["width"] <= 420
        ui.type("exit")
        until(lambda: ui.by_id("terminate")[0]["disabled"])
        checks.append("dedicated session controls stay visible, termination disables on exit")
        print(json.dumps({"passed": True, "artifacts": str(root), "checks": checks}, indent=2))
    except Exception:
        if ui and ui.process.poll() is None:
            ui.shot("failure")
        raise
    finally:
        if ui:
            ui.disconnect()
        if wire:
            wire.close()
        if server.poll() is None:
            server.terminate()
            server.wait(timeout=8)


if __name__ == "__main__":
    if sys.argv[1:] == ["--titlebar"]:
        titlebar_smoke()
    else:
        main()
