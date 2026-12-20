#!/usr/bin/env python3
"""Exercise the passive dashboard with live, focused shell processes."""
from pathlib import Path
import tempfile

from smoke import AppProcess, Window, Wire, until


def main():
    root = Path(tempfile.mkdtemp(prefix="tuty-dashboard-", dir="/tmp"))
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
        command("click id:toggle-dashboard")
        until(lambda: shown("workspace-dashboard"))
        for shell in (left, right, beta_shell):
            until(lambda: shown("dashboard-pane-" + shell["surface"]))
        thumbnail = "dashboard-thumbnail-" + left["surface"]
        until(lambda: shown(thumbnail))
        wire.request("session_input", {"id": session, "input": {"Text": "echo DASHBOARD-LIVE-PREVIEW\r"}})
        until(lambda: any("DASHBOARD-LIVE-PREVIEW" in element["label"] for element in shown(thumbnail)))
        command("resize 770 510")
        command("frame 6")
        assert write(alpha / "size-during", session, "stty size > size-during") == before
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
        print("Dashboard search, scope, attention, Escape, split navigation and stable PTY size passed.")
    finally:
        if window:
            window.disconnect()
        if wire:
            wire.close()
        server.terminate()


if __name__ == "__main__":
    main()
