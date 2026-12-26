#!/usr/bin/env python3
"""Check shortcut updates and tool actions in an isolated hidden workspace."""
from pathlib import Path
import subprocess
import tempfile

from smoke import AppProcess, Window, Wire, until


def main():
    root = Path(tempfile.mkdtemp(prefix="tuty-tool-hints-", dir="/tmp"))
    print(f"Tool artifacts: {root}", flush=True)
    project = root / "Project"
    project.mkdir()
    server = AppProcess(root / "control.sock")
    window = wire = None
    try:
        wire = Wire(root / "control.sock")
        wire.request("layout", {"action": "create_workspace", "root": str(project)})
        window = Window(root, None)
        command = window.command

        def shown(element):
            return command("find id:" + element)["elements"]

        def screenshot(name):
            command("frame 3")
            command(f"screenshot {root / name}.png")

        def check_labels(file, search):
            for element, expected in (("find-file", file), ("find-text", search)):
                until(lambda: shown(element))
                label = shown(element)[0]["label"]
                assert label == expected, (element, label, expected)

        def picker(key, fields):
            command("frame 3")
            command("key " + key)
            screenshot(f"{key}-{fields}")
            until(lambda: len(command("find role:textinput within=project-editor")["elements"]) == fields)
            command("key escape")
            until(lambda: not command("find role:textinput within=project-editor")["elements"])

        command("resize 1000 700")
        until(lambda: shown("terminal"))
        layout = wire.request("tree", {"revision": None})["value"]
        workspace = layout["tree"]["workspaces"][0]
        surface = layout["surfaces"][0]
        closed = wire.request("close_terminals", {"confirmed": True, "target": {
            "workspace": workspace["id"], "tab": workspace["active_tab"], "pane": None,
            "bindings": [[surface["id"], surface["session"]]],
        }})
        assert closed["result"] == "layout", closed
        until(lambda: shown("empty-terminal"))
        screenshot("workspace-empty")
        command("click id:empty-terminal")
        until(lambda: shown("terminal"))
        command("key cmd-alt-e")
        check_labels("Find file  ⌘P", "Search project  ⇧⌘F")
        assert shown("tool-as-tab") and shown("tool-as-split")
        screenshot("editor-default")
        command("resize 1000 1800")
        command("key cmd-,")
        command("click id:Keybindings")
        for action, key in (("FindFile", "cmd-alt-7"), ("SearchProject", "cmd-alt-8"),
                            ("OpenProject", "cmd-alt-9")):
            until(lambda: shown("shortcut-" + action))
            command("click id:shortcut-" + action)
            command("key " + key)
            until(lambda: shown("reset-shortcut-" + action))
        command("key escape")
        until(lambda: not shown("appearance-settings"))
        command("resize 1000 700")
        check_labels("Find file  ⌥⌘7", "Search project  ⌥⌘8")
        screenshot("editor-rebound")
        for button in ("quick-open", "editor-search"):
            command("move id:" + button)
            command("wait 750")  # Let the native hover delay elapse for the screenshot.
            screenshot(button + "-hint")
        command("click id:title-drag right")
        until(lambda: command('find role:menuitem label:"Command Palette"')["elements"])
        screenshot("window-context")
        command('click role:menuitem label:"Command Palette"')
        until(lambda: shown("command-palette"))
        command("key escape")
        until(lambda: not shown("command-palette"))
        for previous in ("cmd-p", "cmd-shift-f"):
            command("key " + previous)
            command("frame 3")
            assert not command("find role:textinput within=project-editor")["elements"]
        picker("cmd-alt-7", 1)
        picker("cmd-alt-8", 2)
        command("resize 360 480")
        until(lambda: shown("pinned-extension-overflow"))
        check_labels("Find file  ⌥⌘7", "Search project  ⌥⌘8")
        command("click id:pinned-extension-overflow")
        until(lambda: shown("overflow-tool-as-tab") and shown("overflow-tool-as-split"))
        screenshot("editor-overflow")
        command("key escape")
        command("resize 1000 1800")
        command("key cmd-,")
        command("click id:Keybindings")
        for action in ("FindFile", "SearchProject", "OpenProject"):
            command("click id:reset-shortcut-" + action)
            until(lambda: not shown("reset-shortcut-" + action))
        command("key escape")
        until(lambda: not shown("appearance-settings"))
        command("resize 1000 700")
        check_labels("Find file  ⌘P", "Search project  ⇧⌘F")
        picker("cmd-shift-f", 2)
        picker("cmd-p", 1)
        command("click id:empty-new-file")
        until(lambda: command('find label:"Name"')["elements"])
        command("key escape")
        command("key cmd-alt-g")
        until(lambda: shown("git-retry"))
        screenshot("git-missing")
        subprocess.run(["git", "init", "-q", str(project)], check=True)
        command("click id:git-retry")
        until(lambda: shown("git-view-history"))
        screenshot("git-clean")
        command("resize 360 480")
        until(lambda: shown("pinned-extension-overflow"))
        screenshot("git-narrow")
        command("click id:git-view-history")
        until(lambda: command("find role:textinput within=git")["elements"])
        command("resize 1000 700")
        command("click id:history")
        (project / "notes.txt").write_text("sample\n")
        command("key cmd-r")
        until(lambda: shown("git-file-0"))
        command("click id:git-file-0 right")
        until(lambda: command('find label:"Open in Editor" within=popup-menu')["elements"])
        screenshot("git-context")
        command('click label:"Open in Editor" within=popup-menu')
        until(lambda: command('find label:"notes.txt" within=editor-files')["elements"])
        command('click label:"notes.txt" within=editor-files right')
        until(lambda: command('find label:"Copy Relative Path" within=popup-menu')["elements"])
        screenshot("editor-context")
        command("key escape")
        command('click label:"notes.txt" within=file-tabs')
        picker("cmd-shift-f", 2)
        command('click label:"notes.txt" within=file-tabs right')
        until(lambda: command('find label:"Close Others" within=popup-menu')["elements"])
        screenshot("tab-context")
        print("Verified live rebind, reset, tool overflow, empty actions and file menus.")
    finally:
        if window:
            window.disconnect()
        if wire:
            wire.close()
        server.terminate()


if __name__ == "__main__":
    main()
