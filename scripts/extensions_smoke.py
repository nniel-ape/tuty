#!/usr/bin/env python3
"""Exercise native extensions in a private workspace with a live terminal."""
import subprocess
import tempfile
from pathlib import Path

from smoke import BIN, Window, Wire, until


def main():
    root = Path(tempfile.mkdtemp(prefix="tuty-extensions-", dir="/tmp"))
    print(f"Extension artifacts: {root}", flush=True)
    project = root / "Project"
    project.mkdir()
    source = project / "example.rs"
    source.write_text('fn main() {\n    println!("Hello, world!");\n}\n')
    (project / "README.md").write_text("# Project\n\nAn **example** with a [source file](example.rs).\n")
    socket = root / "control.sock"
    server = subprocess.Popen([BIN / "tuty-server", "--socket", socket])
    window = wire = None
    try:
        until(socket.exists)
        wire = Wire(socket)

        def layout(action, **arguments):
            return wire.request("layout", {"action": action, **arguments})["value"]

        def tree():
            return wire.request("tree", {"revision": None})["value"]

        def workspace():
            return tree()["tree"]["workspaces"][0]

        workspace_id = layout("create_workspace", root=str(project))["tree"]["active"]
        terminal = wire.request("launch", dict(
            workspace=workspace_id, placement={"placement": "tab"},
            name="Shell", program="/bin/sh", args=[],
        ))["value"]
        main_tab = workspace()["active_tab"]
        window = Window(root, None)
        command = window.command

        def shown(element):
            return command("find id:" + element)["elements"]

        def inputs():
            return command("find role:multilinetextinput within=project-editor")["elements"]

        def screenshot(name):
            command(f"screenshot {root / name}.png")

        until(lambda: shown("terminal"))
        command("key cmd-p")
        until(lambda: shown("project-editor") and command("find role:textinput within=project-editor")["elements"])
        command("type delay=2 example.rs")
        until(lambda: shown("editor-match-0"))
        command("key enter")
        until(lambda: any(e["focused"] and "println!" in (e["value"] or "") for e in inputs()))
        editor = next(s["id"] for s in tree()["surfaces"] if s.get("extension"))
        assert workspace()["overlay_visible"]
        screenshot("editor")
        command("key cmd-down")
        command("type delay=2 // draft")
        command("key shift-left shift-left")
        original = source.read_text()
        assert "draft" not in original

        def move(placement):
            layout("move", surface=editor, placement=placement)
            until(lambda: shown("project-editor") and
                  any(e["focused"] and "draft" in (e["value"] or "") for e in inputs()))

        move({"placement": "right", "tab": main_tab})
        until(lambda: shown("split-divider"))
        screenshot("split")
        move({"placement": "left", "tab": main_tab})
        until(lambda: shown("project-editor")[0]["bounds"]["x"] < 300)
        move({"placement": "tab"})
        until(lambda: not shown("split-divider"))
        move({"placement": "overlay"})
        until(lambda: shown("new-overlay-tab"))
        command("type delay=2 g")
        command("key cmd-s")
        until(lambda: source.read_text() == original + "// drag")
        print("Moving a dirty editor preserved the selection and saved the expected bytes.")
        command("key cmd-shift-j")
        until(lambda: shown("terminal") and not shown("switching-terminal"))
        window.type("echo ready > returned")
        until(lambda: (project / "returned").exists())
        assert next(s for s in tree()["surfaces"] if s["id"] == terminal["surface"])["session"] == terminal["session"]["id"]
        print("Original terminal received input after hiding the overlay.")

        window.type(r"printf '\033[2J\033[Hexample.rs:2:5\n' > /dev/tty && touch link-ready")
        until(lambda: (project / "link-ready").exists())
        bounds = shown("terminal")[0]["bounds"]
        x, y = round(bounds["x"] + 38), round(bounds["y"] + 16)
        command("wait 150")  # Let the attached window consume the final PTY snapshot.
        command(f"click {x} {y} mods=cmd")
        until(lambda: workspace()["overlay_visible"] and any(e["focused"] for e in inputs()))
        command("type delay=2 /*jump*/")
        command("key cmd-s")
        until(lambda: source.read_text().splitlines()[1].startswith("    /*jump*/println!"))
        assert len([s for s in tree()["surfaces"] if s.get("extension")]) == 1
        print("Command-click navigated to the requested line and column in the existing editor.")
    except Exception:
        if window and window.process.poll() is None:
            screenshot("failure")
            print("Editor input state", inputs(), flush=True)
        raise
    finally:
        if window:
            window.close(force=True)
        if wire:
            wire.close()
        server.terminate()
        server.wait(timeout=8)


if __name__ == "__main__":
    main()
