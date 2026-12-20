#!/usr/bin/env python3
"""Verify Scratch and Quick Terminal through hidden macOS windows."""
from pathlib import Path
import tempfile

from smoke import AppProcess, Window, Wire, until


def main():
    root = Path(tempfile.mkdtemp(prefix="tuty-auxiliary-", dir="/tmp"))
    print(f"Auxiliary terminal artifacts: {root}", flush=True)
    project = root / "Project"
    project.mkdir()
    sock = root / "control.sock"
    server = AppProcess(sock)
    window = wire = None
    try:
        wire = Wire(sock)
        workspace = wire.request("layout", {
            "action": "create_workspace", "root": str(project),
        })["value"]["tree"]["active"]
        main = wire.request("launch", {
            "workspace": workspace, "placement": {"placement": "tab"},
            "name": "Shell", "program": "/bin/sh", "args": [],
        })["value"]
        window = Window(root, None)
        command = window.command

        def shown(element):
            return command("find id:" + element)["elements"]

        def layout():
            return wire.request("tree", {"revision": None})["value"]

        def auxiliary(scope):
            current = layout()
            address = next((entry for entry in current["tree"]["auxiliary_terminals"]
                            if entry["key"]["scope"] == scope), None)
            return address and next(surface for surface in current["surfaces"]
                                    if surface["id"] == address["surface"])

        def write_into(name, launch):
            window.type(f'printf "%s" "$TUTY_SESSION_ID" > {name}')
            path = project / name
            assert until(lambda: path.read_text() if path.exists() else None) == launch

        until(lambda: any(element["focused"] and element["label"] == "Terminal ready"
                          for element in shown("terminal")))
        command("key cmd-alt-e")
        until(lambda: shown("project-editor"))
        command("key cmd-shift-j")
        until(lambda: shown("scratch-terminal") and shown("project-editor"))
        panel_height = shown("scratch-terminal")[0]["bounds"]["height"]
        edge = shown("scratch-resize")[0]["bounds"]
        command(f'drag id:scratch-resize to {round(edge["x"] + edge["width"] / 2)} {round(edge["y"] - 50)} duration=250')
        def scratch_height():
            return shown("scratch-terminal")[0]["bounds"]["height"]

        until(lambda: scratch_height() > panel_height + 20)
        resized = scratch_height()
        command("click id:expand-scratch")
        until(lambda: shown("scratch-terminal")[0]["bounds"]["height"] > resized)
        command("click id:expand-scratch")
        until(lambda: shown("scratch-terminal")[0]["bounds"]["height"] == resized)
        scratch = auxiliary("workspace_scratch")
        scratch_session = scratch["session"]
        until(lambda: any(element["focused"] and element["label"] == "Terminal ready"
                          for element in shown("terminal")))
        write_into("scratch-session", scratch_session)
        command("key cmd-alt-e")
        until(lambda: shown("project-editor") and not shown("scratch-terminal"))
        command("key cmd-alt-e")
        until(lambda: not shown("project-editor") and any(element["focused"] for element in shown("terminal")))
        command("key cmd-alt-e")
        until(lambda: shown("project-editor"))
        command("key cmd-shift-j")
        until(lambda: any(element["focused"] and element["label"] == "Terminal ready"
                          for element in shown("terminal")))
        write_into("scratch-reopened", scratch_session)
        command("click id:promote-scratch")
        until(lambda: not shown("scratch-terminal") and not shown("project-editor")
              and shown("pane-" + scratch["id"]))
        write_into("scratch-tab", scratch_session)
        command("key cmd-shift-j")
        replacement = until(lambda: auxiliary("workspace_scratch"))
        assert replacement["session"] != scratch_session
        until(lambda: shown("scratch-terminal"))
        terminal_ids = (main["session"]["id"], scratch_session)
        def sessions():
            return {info["id"]: info for info in wire.request("list")["value"]}

        before = sessions()
        long_job = project / "scratch-job-started"
        until(lambda: shown("terminate-scratch"))
        window.type("touch scratch-job-started && sleep 60")
        until(long_job.exists)
        # The GPUI fallback prompt draws unlabelled hit targets at the window center.
        command("resize 1000 700")
        command("click id:terminate-scratch")
        command("frame 3")
        command(f"screenshot {root / 'terminate-scratch.png'}")
        command("click 500 363")
        assert sessions()[replacement["session"]]["status"]["state"] == "running"
        command("click id:terminate-scratch")
        command("frame 3")
        command("click 500 389")
        until(lambda: sessions()[replacement["session"]]["status"]["state"] == "exited")
        after = sessions()
        for id in terminal_ids:
            assert after[id]["pid"] == before[id]["pid"]
            assert after[id]["status"]["state"] == "running"
        command("click id:hide-scratch")
        until(lambda: not shown("scratch-terminal"))

        command("key cmd-shift-p")
        command("type Quick Terminal")
        command("key enter")
        until(lambda: any(w["title"] == "Quick Terminal" for w in command("windows")["windows"]))
        command('target "Quick Terminal"')
        until(lambda: any(element["focused"] and element["label"] == "Terminal ready"
                          for element in shown("terminal")))
        quick = auxiliary("quick")
        assert quick["session"] not in (main["session"]["id"], scratch_session, replacement["session"])
        write_into("quick-session", quick["session"])
        command("click id:hide-quick-terminal")
        command('target "Tuty"')
        until(lambda: len(command("windows")["windows"]) == 1)
        command("key cmd-shift-p")
        command("type Quick Terminal")
        command("key enter")
        until(lambda: len(command("windows")["windows"]) == 2)
        command('target "Quick Terminal"')
        until(lambda: any(element["focused"] and element["label"] == "Terminal ready"
                          for element in shown("terminal")))
        write_into("quick-reopened", quick["session"])
        print("Scratch focus, resize, promotion and checked termination passed. Quick reopened with its independent shell.")
    finally:
        if window:
            window.disconnect()
        if wire:
            wire.close()
        server.terminate()


if __name__ == "__main__":
    main()
