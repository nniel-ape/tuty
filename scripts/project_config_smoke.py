#!/usr/bin/env python3
"""Exercise optional project settings against live workspace state."""
from pathlib import Path
import tempfile
import tomllib

from smoke import AppProcess, Window, Wire, until


def main():
    root = Path(tempfile.mkdtemp(prefix="tuty-project-config-", dir="/tmp"))
    print(f"Project settings artifacts: {root}", flush=True)
    project = root / "Project"
    project.mkdir()
    (project / "vendor").mkdir()
    (project / "vendor" / "hidden.txt").write_text("Excluded")
    (project / "scratch").mkdir()
    (project / "shown.txt").write_text("Visible")
    shared = project / ".tuty" / "config.toml"
    shared.parent.mkdir()
    shared.write_text("""
[workspace]
name = "Shared project name"
icon = "server"
color = "#7895CB"
[extensions]
enabled = ["editor"]
[extensions.editor]
exclude = ["vendor"]
[extension_bar]
position = "left"
[scratch]
scope = "tab"
directory = "scratch"
""")
    socket = root / "control.sock"
    server = AppProcess(socket)
    wire = window = None
    try:
        wire = Wire(socket)
        workspace = wire.request("layout", {
            "action": "create_workspace", "root": str(project),
        })["value"]["tree"]["active"]
        main_session = wire.request("launch", {
            "workspace": workspace, "placement": {"placement": "tab"},
            "name": "Shell", "program": "/bin/sh", "args": [],
        })["value"]["session"]
        window = Window(root, None)
        command = window.command

        def shown(id):
            return command("find id:" + id)["elements"]

        def layout():
            return wire.request("tree", {"revision": None})["value"]

        until(lambda: any(element["label"] == "Shared project name" for element in shown("workspace-" + workspace)))
        assert shown("extension-bar")[0]["bounds"]["width"] < 60
        assert not shown("extension-bar-git")
        command("key cmd-alt-g")
        command("frame 3")
        assert not shown("git")
        command("key cmd-alt-e")
        until(lambda: shown("project-editor"))
        until(lambda: command('find label:"shown.txt" within=editor-files')["elements"])
        assert not command('find label:"vendor" within=editor-files')["elements"]

        command("key cmd-shift-j")
        until(lambda: shown("scratch-terminal")
              and any(element["focused"] and element["label"] == "Terminal ready" for element in shown("terminal")))
        window.type("pwd > scratch-directory")
        record = project / "scratch" / "scratch-directory"
        assert Path(until(lambda: record.read_text().strip() if record.exists() else None)).samefile(project / "scratch")
        assert any(item["key"]["scope"] == "tab_scratch" for item in layout()["tree"]["auxiliary_terminals"])
        command("click id:hide-scratch")
        command("key cmd-alt-e")
        until(lambda: not shown("project-editor"))

        command("key cmd-,")
        command("click id:Workspaces")
        command("click id:project-bar-Right")
        command("click id:project-git-Enabled")
        command("click id:project-scratch-Workspace")
        command("key escape")
        until(lambda: shown("extension-bar-git") and shown("extension-bar")[0]["bounds"]["x"] > 900)
        command("key cmd-alt-g")
        until(lambda: shown("git"))
        command("key cmd-alt-g")
        until(lambda: not shown("git"))
        command("key cmd-shift-j")
        until(lambda: any(item["key"]["scope"] == "workspace_scratch" for item in layout()["tree"]["auxiliary_terminals"]))
        command("key cmd-shift-j")

        settings = root / "settings.toml"
        until(lambda: settings.exists() and tomllib.loads(settings.read_text()).get("projects", {}).get("overrides"))
        assert "position = \"left\"" in shared.read_text()
        assert 'enabled = ["editor"]' in shared.read_text()

        shared.write_text('[workspace]\nname = "Invalid replacement"\n[[hooks]]\nprogram = "sh"\n')
        until(lambda: shown("project-config-error"))
        assert any(element["label"] == "Shared project name" for element in shown("workspace-" + workspace))
        shared.unlink()
        until(lambda: not shown("project-config-error")
              and any(element["label"] == "Project" for element in shown("workspace-" + workspace)))
        assert shown("extension-bar")[0]["bounds"]["x"] > 900

        other = root / "Other Project"
        (other / ".tuty").mkdir(parents=True)
        (other / ".tuty" / "config.toml").write_text('''
[workspace]
name = "Second project"
[extensions]
enabled = ["editor"]
[extension_bar]
position = "left"
''')
        second = wire.request("layout", {
            "action": "create_workspace", "root": str(other),
        })["value"]["tree"]["active"]
        until(lambda: any(element["label"] == "Second project" for element in shown("workspace-" + second)))
        assert shown("extension-bar")[0]["bounds"]["x"] < 60
        assert not shown("extension-bar-git")
        wire.request("layout", {"action": "activate_workspace", "workspace": workspace})
        until(lambda: shown("extension-bar-git") and shown("extension-bar")[0]["bounds"]["x"] > 900)

        command("key cmd-,")
        command("click id:Keybindings")
        until(lambda: shown("shortcut-OpenEditor"))
        command("click id:shortcut-OpenEditor")
        command("key cmd-alt-9")
        until(lambda: tomllib.loads(settings.read_text()).get("keybindings", {}).get("commands", {}).get("OpenEditor") in ("alt-cmd-9", "cmd-alt-9"))
        command("key escape")
        until(lambda: not shown("appearance-settings"))
        command("key cmd-alt-e")
        command("frame 3")
        assert not shown("project-editor")
        command("key cmd-alt-9")
        until(lambda: shown("project-editor"))
        command("key cmd-alt-9")
        until(lambda: not shown("project-editor"))
        live = wire.request("list")["value"]
        assert any(info["id"] == main_session["id"] and info["pid"] == main_session["pid"]
                   and info["status"]["state"] == "running" for info in live)
        print("Shared metadata and exclusions, personal precedence, scratch cwd, reload safety, rebindable shortcuts and live PID passed.")
    finally:
        if window:
            window.disconnect()
        if wire:
            wire.close()
        server.terminate()


if __name__ == "__main__":
    main()
