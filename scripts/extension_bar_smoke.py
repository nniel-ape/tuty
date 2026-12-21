#!/usr/bin/env python3
"""Exercise the Extension Bar and Git popover in an isolated macOS profile."""
from pathlib import Path
import subprocess
import tempfile
import tomllib

from smoke import AppProcess, Window, Wire, until


def main():
    root = Path(tempfile.mkdtemp(prefix="tuty-extension-bar-", dir="/tmp"))
    print(f"Extension Bar artifacts: {root}", flush=True)
    project = root / "Project"
    project.mkdir()
    subprocess.run(["git", "-C", project, "init", "-q", "--initial-branch=bar-fixture"],
                   check=True, timeout=5)
    (project / "notes.txt").write_text("Notes\n")
    socket = root / "control.sock"
    server = AppProcess(socket)
    window = wire = None
    try:
        wire = Wire(socket)
        workspace = wire.request("layout", {
            "action": "create_workspace", "root": str(project),
        })["value"]["tree"]["active"]
        terminal = wire.request("launch", {
            "workspace": workspace, "placement": {"placement": "tab"},
            "name": "Shell", "program": "/bin/sh", "args": [],
        })["value"]
        window = Window(root, None)
        command = window.command

        def shown(id):
            return command("find id:" + id)["elements"]

        def first(id):
            return until(lambda: shown(id))[0]

        def check_bottom_row(height):
            actions = first("sidebar-actions")["bounds"]
            extensions = first("extension-bar")["bounds"]
            divider = first("sidebar-divider")["bounds"]
            assert actions["y"] == extensions["y"]
            assert actions["height"] == extensions["height"] == height
            assert actions["x"] + actions["width"] == extensions["x"]
            assert divider["x"] + divider["width"] + 1 == extensions["x"], (divider, extensions)
            assert divider["y"] + divider["height"] == actions["y"]
            for id in ("open-project", "new-tab", "open-settings"):
                button = first(id)["bounds"]
                assert button["y"] >= actions["y"]
                assert button["y"] + button["height"] <= actions["y"] + height

        def size(name):
            path = project / name
            window.type("stty size > " + name)
            return until(lambda: path.read_text().strip() if path.exists() else None)

        until(lambda: any(element["focused"] and element["label"] == "Terminal ready"
                          for element in shown("terminal")))
        check_bottom_row(27)
        assert not shown("open-palette")
        command("click id:new-tab")
        new_tab_options = until(lambda: command('find role:menuitem label:"New Terminal Tab"')["elements"])
        assert new_tab_options[0]["bounds"]["y"] < first("sidebar-actions")["bounds"]["y"]
        command("key escape")
        divider = first("sidebar-divider")["bounds"]
        command("down id:sidebar-divider")
        command("move 320 280")
        until(lambda: first("extension-bar")["bounds"]["x"] > 300)
        check_bottom_row(27)
        command("key escape")
        command("up 320 280")
        until(lambda: first("sidebar-divider")["bounds"] == divider)
        command("key cmd-ctrl-s")
        until(lambda: not shown("sidebar-actions") and first("extension-bar")["bounds"]["x"] == 0)
        command("key cmd-ctrl-s")
        check_bottom_row(27)
        command("resize 340 450")
        until(lambda: not shown("sidebar-actions") and first("extension-bar")["bounds"]["x"] == 0)
        command("resize 1000 700")
        check_bottom_row(27)
        before = size("before-popover")
        until(lambda: any("bar-fixture" in item["label"] for item in shown("extension-bar-git")))
        assert first("extension-bar")["bounds"]["y"] > 600
        command("screenshot " + str(root / "bottom-row.png"))
        command("click id:extension-bar-git")
        assert first("git-bar-status")["bounds"]["y"] < first("extension-bar")["bounds"]["y"]
        command("key escape")
        until(lambda: not shown("git-bar-status"))
        until(lambda: any(element["focused"] for element in shown("terminal")))
        assert size("after-popover") == before

        other = wire.request("launch", {
            "workspace": workspace, "placement": {"placement": "tab"},
            "name": "Other shell", "program": "/bin/sh", "args": [],
        })["value"]
        first("pane-" + other["surface"])
        command("click id:extension-bar-git")
        first("git-bar-status")
        wire.request("layout", {"action": "focus", "surface": terminal["surface"]})
        until(lambda: not shown("git-bar-status")
              and any(element["focused"] for element in shown("terminal")))
        window.type('printf "%s" "$TUTY_SESSION_ID" > focused-after-navigation')
        mark = project / "focused-after-navigation"
        assert until(lambda: mark.read_text() if mark.exists() else None) == terminal["session"]["id"]

        command("key cmd-alt-g")
        first("return-to-workspace")
        assert not shown("sidebar-actions")
        assert first("extension-bar")["bounds"]["x"] == 0
        command("click id:extension-bar-git")
        first("git-bar-status")
        command("click id:open-git-from-bar")
        until(lambda: not shown("git-bar-status"))
        assert first("return-to-workspace")
        assert shown("git") and not shown("terminal")
        command("key cmd-alt-0")
        first("workspace-dashboard")
        command("click id:extension-bar-git")
        first("git-bar-status")
        command("click id:open-git-from-bar")
        until(lambda: shown("git") and not shown("workspace-dashboard"))
        command("key cmd-alt-g")
        until(lambda: not shown("return-to-workspace"))

        command("click id:extension-bar-editor")
        until(lambda: shown("project-editor"))
        assert first("extension-bar")["bounds"]["y"] > 600
        command("key cmd-alt-0")
        first("workspace-dashboard")
        command("click id:extension-bar-editor")
        command("key escape")
        until(lambda: shown("project-editor") and not shown("workspace-dashboard"))
        command("key cmd-alt-e")
        until(lambda: not shown("project-editor"))

        command("key cmd-,")
        command('click id:"Extension Bar"')
        command('click id:"editor-When Active"')
        command("key escape")
        until(lambda: not shown("extension-bar-editor"))
        command("key cmd-alt-e")
        first("extension-bar-editor")
        command("key cmd-alt-e")
        until(lambda: not shown("extension-bar-editor"))

        command("key cmd-,")
        command('click id:"Extension Bar"')
        command('click id:"editor-Always"')
        first("drag-extension-editor")
        command('drag id:drag-extension-editor id:extension-settings-git duration=320')
        settings = root / "settings.toml"

        def editor_order():
            if settings.exists():
                return tomllib.loads(settings.read_text()).get("extension_bar", {}).get("order")

        until(lambda: editor_order() == ["editor", "git", "usage-limits"])
        for side in ("Top", "Left", "Right"):
            command(f"click id:extension-bar-position-{side}")
            until(lambda: (bounds := first("extension-bar")["bounds"]) and
                  (bounds["y"] < 100 if side == "Top" else
                   bounds["width"] < 60 and (bounds["x"] < 10 if side == "Left" else bounds["x"] > 900)))
        command("click id:extension-bar-position-Bottom")
        command('click id:"editor-Title Bar"')
        command("key escape")
        until(lambda: not shown("appearance-settings"))
        command("resize 420 450")
        command("click id:pinned-extension-overflow")
        first("overflow-editor")
        assert not shown("git-bar-status")
        command("key escape")
        until(lambda: not shown("overflow-editor"))
        command("click id:extension-bar-git")
        first("git-bar-status")
        assert not shown("overflow-editor")
        command("key escape")
        until(lambda: not shown("git-bar-status"))
        command("resize 1000 700")
        command("key cmd-,")
        command('click id:"Extension Bar"')
        command("click id:extension-bar-position-Hidden")
        until(lambda: not shown("extension-bar"))
        command('click id:"git-Title Bar"')
        command("key escape")
        until(lambda: not shown("appearance-settings"))
        assert first("extension-bar-editor")["bounds"]["y"] < 32
        assert not shown("extension-bar")
        actions = first("sidebar-actions")["bounds"]
        divider = first("sidebar-divider")["bounds"]
        assert actions["y"] + actions["height"] == divider["y"] + divider["height"]
        command("resize 420 450")
        command("click id:pinned-extension-overflow")
        first("overflow-git")
        command("click id:overflow-git")
        first("git-bar-status")
        assert not shown("return-to-workspace")
        command("key escape")
        until(lambda: not shown("git-bar-status"))
        command("resize 1000 700")
        command("key cmd-,")
        command('click id:"Extension Bar"')
        until(lambda: tomllib.loads(settings.read_text())["extension_bar"]["position"] == "hidden")
        original = settings.read_text()
        # Simulate another settings writer changing a field that is already at its default in this window.
        head, git_storage = original.split("[extension_bar.preferences.git]", 1)
        assert 'display = "status"' in git_storage and "padding = 8" in original
        settings.write_text((head + "[extension_bar.preferences.git]" +
                             git_storage.replace('display = "status"', 'display = "text"', 1))
                            .replace("padding = 8", "padding = 17", 1))
        command("click id:reset-extension-bar")
        until(lambda: tomllib.loads(settings.read_text())["extension_bar"]["position"] == "bottom")
        saved = tomllib.loads(settings.read_text())
        assert saved["extension_bar"]["preferences"]["git"]["display"] == "status"
        assert saved["terminal"]["padding"] == 17
        command("key escape")
        assert first("extension-bar")["bounds"]["y"] > 600
        assert first("extension-bar-editor")["bounds"]["y"] > 600

        command("click id:open-settings")
        command('click id:"Extension Bar"')
        command("click id:extension-bar-density-Comfortable")
        command("key escape")
        check_bottom_row(32)

        def editor_placement():
            data = tomllib.loads(settings.read_text())
            overrides = data.get("projects", {}).get("overrides", {})
            return overrides.get(str(project.resolve()), {}).get("panel", {}).get("preferences", {}).get("editor", {}).get("location")

        command("drag id:extension-bar-editor id:drop-title-bar duration=320")
        until(lambda: editor_placement() == "title_bar")
        assert first("extension-bar-editor")["bounds"]["y"] < 50
        command("key cmd-,")
        command('click id:"Extension Bar"')
        command("click id:extension-bar-density-Compact")
        command("key escape")
        check_bottom_row(27)
        assert editor_placement() == "title_bar"
        command("drag id:extension-bar-editor id:drop-bar-trailing duration=320")
        until(lambda: editor_placement() == "trailing")
        assert first("extension-bar-editor")["bounds"]["x"] > 900
        command("key cmd-alt-0")
        first("workspace-dashboard")
        command("down id:extension-bar-editor")
        command("move id:drop-bar-leading")
        command("key escape")
        command("up id:drop-bar-leading")
        assert shown("workspace-dashboard") and editor_placement() == "trailing"
        command("key escape")
        assert first("toggle-dashboard")["bounds"]["x"] < first("toggle-scratch")["bounds"]["x"]
        command("key cmd-,")
        command("click id:Interface")
        command('click id:"title-action-Scratch Terminal-Earlier"')
        command("key escape")
        assert first("toggle-scratch")["bounds"]["x"] < first("toggle-dashboard")["bounds"]["x"]
        command("resize 340 450")
        command("click id:pinned-extension-overflow")
        command("click id:overflow-toggle-dashboard")
        first("workspace-dashboard")
        command("key escape")

        command("drag id:extension-bar-editor id:drop-title-bar duration=320")
        until(lambda: editor_placement() == "title_bar")
        command("click id:pinned-extension-overflow")
        command("drag id:overflow-editor id:drop-bar-trailing duration=320")
        until(lambda: editor_placement() == "trailing")
        until(lambda: not shown("overflow-toggle-dashboard"))
        command("click id:pinned-extension-overflow")
        first("overflow-toggle-dashboard")
        command("resize 1000 700")
        window.type('printf "%s" "$TUTY_SESSION_ID" > after-overflow-resize')
        mark = project / "after-overflow-resize"
        assert until(lambda: mark.read_text() if mark.exists() else None) == terminal["session"]["id"]
        command("resize 340 450")
        assert not shown("overflow-toggle-dashboard")
        command("resize 1000 700")

        command("drag id:extension-bar-editor id:drop-title-bar duration=320")
        until(lambda: editor_placement() == "title_bar")
        command("click id:extension-bar-git right")
        command('click role:menuitem label:"Move to Title Bar"')
        until(lambda: first("extension-bar-git")["bounds"]["y"] < 50)
        command("key cmd-alt-e")
        first("project-editor")
        command("resize 340 190")
        command("click id:pinned-extension-overflow")
        assert first("overflow-split-right")["disabled"]
        menu = first("overflow-editor")["bounds"]
        command(f'scroll {round(menu["x"] + menu["width"] / 2)} {round(menu["y"] + menu["height"] / 2)} 0 -14 line')
        until(lambda: any(element["visible"] for element in shown("overflow-close-fullscreen-tool")))
        command("click id:overflow-close-fullscreen-tool")
        until(lambda: not shown("project-editor"))
        command("resize 1000 700")

        def git(path, *args):
            return subprocess.check_output([
                "git", "-C", path, "-c", "user.name=Tuty Test", "-c", "user.email=test@example.invalid",
                "-c", "commit.gpgSign=false", "-c", "core.hooksPath=/dev/null", *args,
            ], text=True, timeout=8).strip()

        remote = root / "remote.git"
        git(root, "init", "--bare", "--initial-branch=bar-fixture", str(remote))
        git(project, "add", "--all")
        git(project, "commit", "-m", "Popover fixture")
        git(project, "branch", "topic")
        git(project, "remote", "add", "origin", str(remote))
        git(project, "push", "-u", "origin", "bar-fixture")
        peer = root / "Peer"
        git(root, "clone", str(remote), str(peer))
        (peer / "notes.txt").write_text("Peer update\n")
        git(peer, "commit", "-am", "Peer update")
        git(peer, "push")

        def operation(name):
            until(lambda: any(element["visible"] and not element["disabled"]
                              for element in shown("git-quick-" + name)))
            command("click id:git-quick-" + name)
            command("click id:git-quick-confirm")
            until(lambda: any(name.title() + " complete" in element["label"]
                              for element in shown("git-quick-result")))

        command("click id:extension-bar-git")
        operation("fetch")
        operation("pull")
        assert (project / "notes.txt").read_text() == "Peer update\n"
        command("key escape")
        (project / "notes.txt").write_text("Pushed from Popover\n")
        git(project, "commit", "-am", "Popover push")
        command("click id:extension-bar-git")
        operation("push")
        assert git(remote, "show", "bar-fixture:notes.txt") == "Pushed from Popover"

        def switch_topic():
            until(lambda: any(not element["disabled"] for element in shown("git-quick-branches")))
            command("click id:git-quick-branches")
            command("click id:git-quick-branch-topic")
            command("click id:git-quick-confirm")

        command("key escape")
        command("key cmd-alt-e")
        first("project-editor")
        until(lambda: command('find label:"notes.txt" within=editor-files')["elements"])
        command('click label:"notes.txt" within=editor-files')
        until(lambda: any(element["focused"] and element["label"] == "notes.txt"
                          for element in command("find role:multilinetextinput within=project-editor")["elements"]))
        command("type draft")
        command("click id:extension-bar-git")
        switch_topic()
        until(lambda: any("Save the open Editor drafts" in element["label"]
                          for element in shown("git-quick-error")))
        assert git(project, "branch", "--show-current") == "bar-fixture"
        assert (project / "notes.txt").read_text() == "Pushed from Popover\n"
        command("key escape")
        command("key cmd-z")
        command("key cmd-s")
        command("key cmd-alt-e")
        until(lambda: not shown("project-editor"))
        command("click id:extension-bar-git")
        switch_topic()
        until(lambda: git(project, "branch", "--show-current") == "topic")
        until(lambda: any("Switched to topic" in element["label"] for element in shown("git-quick-result")))
        assert not shown("return-to-workspace")

        linked = root / "Linked"
        git(project, "worktree", "add", "-b", "other", str(linked), "bar-fixture")
        wire.request("layout", {"action": "create_workspace", "root": str(linked)})
        until(lambda: any("other" in element["label"] for element in shown("extension-bar-git")))
        command("click id:extension-bar-git")
        until(lambda: any(not element["disabled"] for element in shown("git-quick-branches")))
        assert git(linked, "branch", "--show-current") == "other"
        assert not shown("git-quick-result")
        live = wire.request("list")["value"]
        assert any(info["id"] == terminal["session"]["id"]
                   and info["pid"] == terminal["session"]["pid"] for info in live)
        print("Bar status, popover focus, PTY size, pinning, overflow and local Git actions passed.")
    finally:
        if window:
            window.disconnect()
        if wire:
            wire.close()
        server.terminate()


if __name__ == "__main__":
    main()
