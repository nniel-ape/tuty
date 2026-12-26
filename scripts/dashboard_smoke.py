#!/usr/bin/env python3
"""Exercise the passive dashboard with live, focused shell processes."""
import argparse
from pathlib import Path
from statistics import median
import tempfile
from time import perf_counter

from smoke import AppProcess, Window, Wire, until


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--theme", choices=("dark", "light"), default="dark")
    parser.add_argument("--crowded", action="store_true", help="Capture and time a dashboard with many live tabs")
    args = parser.parse_args()
    root = Path(tempfile.mkdtemp(prefix="tdash-", dir="/tmp"))
    (root / "settings.toml").write_text(f'[appearance]\ntheme = "{args.theme}"\n')
    print(f"Dashboard artifacts: {root}", flush=True)
    alpha = root / "Alpha"
    beta = root / "Beta"
    alpha.mkdir()
    beta.mkdir()
    socket = root / "control.sock"
    server = AppProcess(socket)
    window = wire = None
    try:
        wire = Wire(socket)

        def action(name, **args):
            return wire.request("layout", {"action": name, **args})["value"]

        def launch(workspace, name, **placement):
            return wire.request("launch", {
                "workspace": workspace, "placement": placement, "name": name,
                "program": "/bin/sh", "args": [],
            })["value"]

        project = action("create_workspace", root=str(alpha))["tree"]["active"]
        left = launch(project, "Dashboard split", placement="tab")
        tree = wire.request("tree", {"revision": None})["value"]["tree"]
        tab = tree["workspaces"][0]["active_tab"]
        right = launch(project, "Right", placement="right", tab=tab)
        other = action("create_workspace", root=str(beta))["tree"]["active"]
        beta_shell = launch(other, "Beta session", placement="tab")
        action("resize", tab=tab, ratio=650)
        action("focus", surface=left["surface"])
        session = left["session"]["id"]
        window = Window(root, None)
        command = window.command

        def shown(id):
            return command("find id:" + id)["elements"]

        def ready(surface):
            return any(element["focused"] and element["label"] == "Terminal ready"
                       for element in command(f"find id:terminal within=pane-{surface}")["elements"])

        def write(name, shell, command_line):
            wire.request("session_input", {"id": shell, "input": {"Text": command_line + "\r"}})
            return until(lambda: name.read_text().strip() if name.exists() else None)

        until(lambda: ready(left["surface"]))
        before = write(alpha / "size-before", session, "stty size > size-before")
        wire.request("activity", {"id": beta_shell["session"]["id"],
                                  "update": {"kind": "notification", "text": "Attention"}})
        wire.request("session_input", {"id": session, "input": {"Text": "printf '\\033]9;4;4;61\\007'\r"}})
        command("click id:toggle-dashboard")
        until(lambda: shown("workspace-dashboard"))
        for shell in (left, right, beta_shell):
            until(lambda: shown("dashboard-pane-" + shell["surface"]))
        until(lambda: any("Paused 61%" in e["label"] for e in shown("dashboard-pane-" + left["surface"])))
        thumbnail = "dashboard-thumbnail-" + left["surface"]
        until(lambda: shown(thumbnail))
        wire.request("session_input", {"id": session, "input": {"Text": "echo DASHBOARD-LIVE-PREVIEW\r"}})
        until(lambda: any("DASHBOARD-LIVE-PREVIEW" in element["label"] for element in shown(thumbnail)))
        def pane_bounds(shell):
            return shown("dashboard-pane-" + shell["surface"])[0]["bounds"]

        command("resize 1200 780")
        command("frame 6")
        assert abs(pane_bounds(left)["y"] - pane_bounds(right)["y"]) < 2
        assert pane_bounds(left)["width"] > pane_bounds(right)["width"] * 1.7
        command("screenshot " + str(root / "dashboard-wide.png"))
        # Color the last cells of the existing PTY viewport. The thumbnail
        # can get very small without changing the terminal's own dimensions.
        right_session = right["session"]["id"]
        right_size = write(alpha / "size-right", right_session, "stty size > size-right")
        rows, columns = map(int, right_size.split())
        shell_columns = int(before.split()[1])
        wire.request("session_input", {"id": session, "input": {"Text":
            f"printf '\\033[2J\\033[HLEFT界\\033[1;{shell_columns}H\\033[45mX\\033[0m\\033[1;7H'; sleep 60\r"}})
        wire.request("session_input", {"id": right_session, "input": {"Text":
            f"printf '\\033[?1049h\\033[2J\\033[HALT界\\033[{rows};{columns}H\\033[46mY\\033[0m\\033[H'; sleep 60\r"}})
        right_thumbnail = "dashboard-thumbnail-" + right["surface"]
        until(lambda: any("ALT界" in item["label"] and "Y" in item["label"]
                          for item in shown(right_thumbnail)))
        until(lambda: any("LEFT界" in item["label"] and "X" in item["label"]
                          for item in shown(thumbnail)))
        for ratio in (500, 100, 900):
            action("resize", tab=tab, ratio=ratio)
            until(lambda: abs(pane_bounds(left)["width"] /
                              (pane_bounds(left)["width"] + pane_bounds(right)["width"])
                              - ratio / 1000) < 0.02)
            command("screenshot " + str(root / f"dashboard-ratio-{ratio}.png"))
        wire.request("activity", {"id": session,
                                  "update": {"kind": "notification", "text": "Compact preview"}})
        wire.request("set_split", {"session": session, "mode": "on", "axis": "horizontal"})
        action("resize", tab=tab, ratio=100)
        until(lambda: pane_bounds(right)["y"] > pane_bounds(left)["y"]
              and pane_bounds(left)["height"] < 35)
        command("screenshot " + str(root / "dashboard-stacked-100.png"))
        wire.request("activity", {"id": session, "update": {"kind": "notification", "text": None}})
        wire.request("set_split", {"session": session, "mode": "on", "axis": "vertical"})
        until(lambda: abs(pane_bounds(right)["y"] - pane_bounds(left)["y"]) < 2)
        wire.request("session_input", {"id": session, "input": {"Text": "\x03"}})
        wire.request("session_input", {"id": right_session, "input": {"Text": "\x03printf '\\033[?1049l'\r"}})
        action("resize", tab=tab, ratio=650)
        project_header = "dashboard-project-" + project
        command("click id:" + project_header)
        until(lambda: not shown("dashboard-pane-" + left["surface"]))
        command("click id:" + project_header)
        until(lambda: shown("dashboard-pane-" + left["surface"]))
        wire.request("set_split", {"session": session, "mode": "on", "axis": "horizontal"})
        until(lambda: pane_bounds(right)["y"] > pane_bounds(left)["y"])
        assert pane_bounds(left)["height"] > pane_bounds(right)["height"] * 1.7
        command("resize 770 510")
        command("frame 6")
        for shell in (left, right, beta_shell):
            until(lambda: shown("dashboard-thumbnail-" + shell["surface"]))
        command("screenshot " + str(root / "dashboard-narrow.png"))
        command("move id:dashboard-pane-" + right["surface"])
        until(lambda: any(item["selected"] for item in shown("dashboard-pane-" + right["surface"])))
        command("move id:dashboard-pane-" + left["surface"])
        until(lambda: any(item["selected"] for item in shown("dashboard-pane-" + left["surface"])))
        assert write(alpha / "size-during", session, "stty size > size-during") == before
        wire.request("set_split", {"session": session, "mode": "on", "axis": "vertical"})
        command("type touch MUST_NOT_REACH_PTY")
        until(lambda: not shown("dashboard-pane-" + left["surface"]))
        command("key enter")
        assert not (alpha / "MUST_NOT_REACH_PTY").exists()
        command("key escape")
        until(lambda: not shown("workspace-dashboard") and ready(left["surface"]))
        window.type('printf "%s" "$TUTY_SESSION_ID" > focused-after-dashboard')
        assert until(lambda: (alpha / "focused-after-dashboard").read_text()
                     if (alpha / "focused-after-dashboard").exists() else None) == session

        command("key cmd-alt-0")
        until(lambda: shown("workspace-dashboard"))
        command('click id:"dashboard-filter-Needs Attention"')
        until(lambda: shown("dashboard-pane-" + beta_shell["surface"])
              and not shown("dashboard-pane-" + left["surface"]))
        command("click id:dashboard-scope")
        until(lambda: not shown("dashboard-pane-" + beta_shell["surface"]))
        command("click id:dashboard-filter-All")
        first = shown("dashboard-pane-" + left["surface"])
        assert first
        command("type Dashboard split")
        until(lambda: any(element["selected"] for element in shown("dashboard-pane-" + left["surface"])))
        command("key down")
        until(lambda: any(element["selected"] for element in shown("dashboard-pane-" + right["surface"])))
        command("key enter")
        until(lambda: not shown("workspace-dashboard") and ready(right["surface"]))
        window.type('printf "%s" "$TUTY_SESSION_ID" > selected-right')
        assert until(lambda: (alpha / "selected-right").read_text()
                     if (alpha / "selected-right").exists() else None) == right["session"]["id"]
        command("key cmd-alt-e")
        until(lambda: shown("project-editor"))
        command("key cmd-shift-j")
        until(lambda: shown("scratch-terminal"))
        command("key cmd-alt-0")
        until(lambda: shown("workspace-dashboard"))
        command("key escape")
        until(lambda: not shown("workspace-dashboard") and shown("scratch-terminal")
              and any(element["focused"] for element in shown("terminal")))
        command("click id:hide-scratch")
        until(lambda: shown("project-editor") and not shown("scratch-terminal"))

        action("focus", surface=beta_shell["surface"])
        until(lambda: ready(beta_shell["surface"]))
        command("key cmd-shift-j")
        until(lambda: shown("scratch-terminal")
              and any(element["focused"] and element["label"] == "Terminal ready" for element in shown("terminal")))
        window.type('printf "%s" "$TUTY_SESSION_ID" > scratch-before-dashboard')
        scratch_file = beta / "scratch-before-dashboard"
        scratch_session = until(lambda: scratch_file.read_text() if scratch_file.exists() else None)
        assert scratch_session != beta_shell["session"]["id"]
        action("focus", surface=left["surface"])
        until(lambda: shown("project-editor") and not shown("scratch-terminal"))
        command("key cmd-alt-0")
        beta_card = "dashboard-pane-" + beta_shell["surface"]
        until(lambda: shown(beta_card))
        command("click id:" + beta_card)
        until(lambda: not shown("workspace-dashboard")
              and any(element["focused"] and element["label"] == "Terminal ready" for element in shown("terminal")))
        window.type('printf "%s" "$TUTY_SESSION_ID" > selected-beta')
        selected_file = beta / "selected-beta"
        assert until(lambda: selected_file.read_text() if selected_file.exists() else None) == beta_shell["session"]["id"]
        assert not shown("scratch-terminal")
        command("key cmd-shift-j")
        until(lambda: shown("scratch-terminal")
              and any(element["focused"] and element["label"] == "Terminal ready" for element in shown("terminal")))
        window.type('printf "%s" "$TUTY_SESSION_ID" > scratch-after-dashboard')
        scratch_file = beta / "scratch-after-dashboard"
        assert until(lambda: scratch_file.read_text() if scratch_file.exists() else None) == scratch_session
        command("key cmd-alt-0")
        until(lambda: shown("workspace-dashboard"))
        command("click id:dashboard-projects")
        until(lambda: shown("dashboard-project-list"))
        command("click id:dashboard-list-tab-" + tab)
        until(lambda: not shown("workspace-dashboard") and ready(left["surface"]))

        if args.crowded:
            gamma = root / "Gamma"
            gamma.mkdir()
            crowded = action("create_workspace", root=str(gamma))["tree"]["active"]
            shells = [launch(crowded, f"Live job {i + 1}", placement="tab") for i in range(24)]
            for i, shell in enumerate(shells):
                marker = f"JOB-{i + 1:02}-LIVE"
                wire.request("session_input", {"id": shell["session"]["id"], "input": {
                    "Text": f"for i in 1 2 3 4 5 6 7 8; do echo {marker} check-$i; done\r",
                }})
            last = shells[-1]["surface"]
            action("focus", surface=last)
            until(lambda: ready(last))
            command("resize 1700 1000")
            command("frame 6")
            started = perf_counter()
            command("key cmd-alt-0")
            until(lambda: any("JOB-24-LIVE" in item["label"]
                              for item in shown("dashboard-thumbnail-" + last)))
            first_preview = perf_counter() - started
            for shell in shells[-8:]:
                until(lambda: shown("dashboard-thumbnail-" + shell["surface"]))
            command("screenshot " + str(root / "dashboard-crowded.png"))
            samples = []
            for sequence in range(5):
                marker = f"UPDATE-{sequence}-READY"
                started = perf_counter()
                wire.request("session_input", {"id": shells[-1]["session"]["id"], "input": {
                    "Text": f"echo {marker}\r",
                }})
                until(lambda: any(marker in item["label"] for item in shown("dashboard-thumbnail-" + last)))
                samples.append(perf_counter() - started)
            print(f"24 live tabs, first selected preview {first_preview * 1000:.0f} ms, "
                  f"selected updates median {median(samples) * 1000:.0f} ms, max {max(samples) * 1000:.0f} ms")
            command("key up")
            previous = shells[-2]["surface"]
            until(lambda: any(item["selected"] for item in shown("dashboard-pane-" + previous)))
            command("key enter")
            until(lambda: not shown("workspace-dashboard") and ready(previous))

        print("Dashboard search, scope, attention, Escape, split navigation and stable PTY size passed.")
    finally:
        if window:
            window.disconnect()
        if wire:
            wire.close()
        server.terminate()


if __name__ == "__main__":
    main()
