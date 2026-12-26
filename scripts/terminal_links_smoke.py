#!/usr/bin/env python3
"""Exercise Command-click through an isolated PTY and hidden debug driver."""
import json
from pathlib import Path
import subprocess
import tempfile
from urllib.parse import quote

from smoke import AppProcess, BIN, Window, Wire, until


def main():
    root = Path(tempfile.mkdtemp(prefix="tuty-links-", dir="/tmp"))
    print("Link artifacts", root, flush=True)
    project = root / "Project"
    project.mkdir()
    notes = project / "notes.markdown"
    original = "# Project notes\nSecond line\n"
    notes.write_text(original)
    page = project / "a #b.HTM"
    page.write_text("<h1 id='intro'>Fixture</h1>")
    plain = project / "page.html"
    plain.write_text("<p id='section'>Fixture</p>")
    socket = root / "control.sock"
    server = AppProcess(socket)
    wire = window = None
    try:
        wire = Wire(socket)
        workspace = wire.request("layout", {
            "action": "create_workspace", "root": str(project),
        })["value"]["tree"]["active"]
        terminal = wire.request("launch", dict(
            workspace=workspace, placement={"placement": "tab"},
            name="Links", program="/bin/sh", args=[],
        ))["value"]
        session = terminal["session"]["id"]
        cli = [BIN / "tuty", "--socket", socket, "tree", "--json"]
        assert any(s["session"] == session for s in
                   json.loads(subprocess.check_output(cli, timeout=5))["surfaces"])
        window = Window(root, None)
        command = window.command

        def shown(element):
            return command("find id:" + element)["elements"]

        def preview():
            return command('find label:"Markdown preview"')["elements"]

        def editing(text):
            return any(e["focused"] and text in (e["value"] or "") for e in
                       command("find role:multilinetextinput within=project-editor")["elements"])

        def shot(name):
            command("wait 350")  # Let the fullscreen transition finish.
            command("frame 3")
            command(f"screenshot {root / name}.png")

        def click(name, target, osc=False):
            if shown("return-to-workspace"):
                command("click id:return-to-workspace")
            until(lambda: shown("terminal") and not shown("switching-terminal"))
            text = f"\033]8;;{target}\007Open link\033]8;;\007" if osc else target
            (project / "fixture").write_text(f"\033[2J\033[H{text}\r\nready-{name}\r\n")
            window.type("cat fixture && touch ready-" + name)
            until(lambda: (project / ("ready-" + name)).exists())
            command("wait 150")
            bounds = shown("terminal")[0]["bounds"]
            command(f"click {round(bounds['x'] + 38)} {round(bounds['y'] + 16)} mods=cmd")

        for name, target, expected, osc in [
            ("fragment", "page.html#section", plain.resolve().as_uri() + "#section", False),
            ("query", "page.html?q=one&v=2#section", plain.resolve().as_uri() + "?q=one&v=2#section", False),
            ("osc", page.resolve().as_uri() + "?q=два слова#intro",
             page.resolve().as_uri() + "?q=" + quote("два слова") + "#intro", True),
        ]:
            click(name, target, osc)
            until(lambda: any(e["label"] == expected for e in shown("workspace-status")))
            assert not shown("project-editor")
            print(name, expected, flush=True)
            shot(name)

        click("preview", "notes.markdown#project-notes")
        until(preview)
        shot("preview")
        command("key cmd-shift-m")
        until(lambda: editing("Second line"))
        command("key cmd-down")
        command("type delay=2 retained draft")
        until(lambda: editing("retained draft"))
        click("dirty", notes.resolve().as_uri() + "#project-notes", True)
        until(preview)
        shot("dirty-preview")
        click("source", "notes.markdown:2:1")
        until(lambda: editing("retained draft") and not preview())
        command("type delay=2 Jump")
        until(lambda: editing("JumpSecond line"))
        assert notes.read_text() == original
        shot("source")
        click("html-source", page.resolve().as_uri() + "#L1", True)
        until(lambda: editing("Fixture"))
        shot("html-source")
        print("Dirty preview, source position and OSC HTML source passed.")
    finally:
        if window:
            window.disconnect()
        if wire:
            wire.close()
        server.terminate()


if __name__ == "__main__":
    main()
