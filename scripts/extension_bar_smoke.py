#!/usr/bin/env python3
"""Build the UI driver and exercise the Extension Bar in an isolated macOS profile."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import tomllib

import smoke
from smoke import until


def build_driver():
    # A normal debug build omits the driver. Cargo may also use a target
    # directory outside this checkout, so follow the artifact from this build.
    output = subprocess.check_output([
        "cargo", "build", "--workspace", "--locked", "--features", "tuty-app/ui-driver",
        "--message-format=json-render-diagnostics",
    ], cwd=Path(__file__).resolve().parents[1], text=True)
    for line in output.splitlines():
        event = json.loads(line)
        if (event["reason"] == "compiler-artifact" and event["target"]["name"] == "tuty-app"
                and event["executable"]):
            return Path(event["executable"]).parent
    raise RuntimeError("Cargo did not report a tuty-app executable")


def main():
    if "TUTY_TEST_BIN" not in os.environ:
        smoke.BIN = build_driver()
    root = Path(tempfile.mkdtemp(prefix="tuty-extension-bar-", dir="/tmp"))
    print(f"Extension Bar artifacts: {root}", flush=True)
    project = root / "Project"
    project.mkdir()
    subprocess.run(["git", "-C", project, "init", "-q", "--initial-branch=x"],
                   check=True, timeout=5)
    (project / "notes.txt").write_text("Notes\n")
    socket = root / "control.sock"
    server = smoke.AppProcess(socket)
    window = wire = None
    try:
        wire = smoke.Wire(socket)
        workspace = wire.request("layout", {
            "action": "create_workspace", "root": str(project),
        })["value"]["tree"]["active"]
        terminal = wire.request("launch", {
            "workspace": workspace, "placement": {"placement": "tab"},
            "name": "Shell", "program": "/bin/sh", "args": [],
        })["value"]
        window = smoke.Window(root, None)
        command = window.command

        settings = root / "settings.toml"

        def toggle_popup(expected):
            command("key cmd-,")
            command("click id:Extensions")
            command('click id:"Show Git popup on click"')
            until(lambda: settings.exists() and tomllib.loads(settings.read_text()).get(
                "interface", {}).get("show_git_popup_on_click") is expected)
            command("key escape")
            until(lambda: not shown("appearance-settings"))

        def open_git(overflow=None):
            if overflow:
                command("click id:" + overflow)
                first("overflow-git")
                command("click id:overflow-git")
            else:
                command("click id:extension-bar-git")
            until(lambda: shown("git") and not shown("workspace-dashboard"))
            assert not shown("git-bar-status") and not shown("overflow-git")

        def close_git():
            command("key cmd-alt-g")
            until(lambda: not shown("return-to-workspace") and shown("terminal"))

        def shown(id):
            return command("find id:" + id)["elements"]

        def first(id):
            return until(lambda: shown(id))[0]

        def begin_edit(target="id:extension-bar-editor"):
            command(f"click {target} right")
            until(lambda: command('find role:menuitem label:"Customize Extension Bar…"')["elements"])
            command('click role:menuitem label:"Customize Extension Bar…"')
            first("finish-extension-bar-edit")

        def done_edit():
            command("click id:finish-extension-bar-edit")
            until(lambda: not shown("finish-extension-bar-edit"))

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
        open_git()
        open_git()
        close_git()
        command("key cmd-alt-0")
        first("workspace-dashboard")
        open_git()
        close_git()
        begin_edit()
        command("click id:extension-bar-git")
        assert shown("finish-extension-bar-edit") and not shown("git") and not shown("git-bar-status")
        command("click 500 100")
        done_edit()
        # Leave room for only the overflow trigger.
        command("resize 70 700")
        open_git("extension-bar-overflow")
        command("resize 1000 700")
        close_git()
        toggle_popup(True)
        before = size("before-popover")
        until(lambda: any("Git · x ·" in item["label"] for item in shown("extension-bar-git")))
        assert first("extension-bar")["bounds"]["y"] > 600
        wide_git = first("extension-bar-git")["bounds"]["width"]
        assert 32 < wide_git < 140, wide_git
        command("resize 490 700")
        until(lambda: first("extension-bar-git")["bounds"]["width"] == wide_git)
        command("resize 1000 700")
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
        command("click id:customize-extension-bar")
        first("finish-extension-bar-edit")
        command("key tab")
        until(lambda: first("bar-scope-false")["focused"])
        columns = [first(id)["bounds"]["x"] for id in
                   ("bar-scope-false", "extension-bar-position-Bottom", "extension-bar-density-Compact")]
        assert max(columns) - min(columns) <= 1, columns
        # Each grip is separate from the click target and aligned with its column.
        for item, spacer in zip(("git", "editor", "usage-limits"), ("Fixed", "Flexible", "Separator")):
            grip = first("palette-" + item)["bounds"]
            action = first("properties-" + item)["bounds"]
            gap = first("palette-" + spacer)["bounds"]
            assert grip["x"] + grip["width"] <= action["x"]
            assert abs(grip["x"] - gap["x"]) <= 1
        command("drag id:palette-Fixed id:extension-bar-editor duration=320")
        first("space-2")
        command("drag id:palette-Separator id:extension-bar-editor duration=320")
        first("space-3")
        command("drag id:palette-Flexible id:extension-bar-editor duration=320")
        first("space-4")
        command("screenshot " + str(root / "customize.png"))
        command("drag id:space-4 id:properties-editor duration=320")
        until(lambda: not shown("space-4"))
        assert shown("space-1")
        command("click id:reset-extension-bar")
        done_edit()
        command("click id:extension-bar-editor right")
        command('move role:menuitem label:"Visibility"')
        until(lambda: command('find role:menuitem label:"When Active"')["elements"])
        command('click role:menuitem label:"When Active"')
        until(lambda: not shown("extension-bar-editor"))
        command("key cmd-alt-e")
        first("extension-bar-editor")
        command("key cmd-alt-e")
        until(lambda: not shown("extension-bar-editor"))

        begin_edit("id:extension-bar-git")
        command("click id:properties-editor")
        command('move role:menuitem label:"Visibility"')
        until(lambda: command('find role:menuitem label:"Always"')["elements"])
        command('click role:menuitem label:"Always"')
        command("drag id:extension-bar-editor id:extension-bar-git duration=320")

        def editor_order():
            if settings.exists():
                return tomllib.loads(settings.read_text()).get("extension_bar", {}).get("order")

        until(lambda: editor_order()[:3] == ["editor", "git", "usage-limits"])
        for side in ("Top", "Left", "Right"):
            command(f"click id:extension-bar-position-{side}")
            until(lambda: (bounds := first("extension-bar")["bounds"]) and
                  (bounds["y"] < 100 if side == "Top" else
                   bounds["width"] < 60 and (bounds["x"] < 10 if side == "Left" else bounds["x"] > 900)))
        command("click id:extension-bar-position-Bottom")
        command("drag id:extension-bar-editor id:drop-title-bar duration=320")
        done_edit()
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
        command("click id:customize-extension-bar")
        first("finish-extension-bar-edit")
        command("click id:extension-bar-position-Hidden")
        until(lambda: not shown("extension-bar"))
        command("drag id:palette-git id:drop-title-bar duration=320")
        done_edit()
        until(lambda: not shown("appearance-settings"))
        assert first("extension-bar-editor")["bounds"]["y"] < 32
        assert not shown("extension-bar")
        actions = first("sidebar-actions")["bounds"]
        divider = first("sidebar-divider")["bounds"]
        assert actions["y"] + actions["height"] == divider["y"] + divider["height"]
        toggle_popup(False)
        assert first("extension-bar-git")["bounds"]["y"] < 50
        open_git()
        open_git()
        close_git()
        command("resize 420 450")
        open_git("pinned-extension-overflow")
        command("resize 1000 700")
        close_git()
        toggle_popup(True)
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
        command("click id:customize-extension-bar")
        first("finish-extension-bar-edit")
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
        command("click id:customize-extension-bar")
        first("finish-extension-bar-edit")
        command("click id:extension-bar-density-Comfortable")
        command("key escape")
        check_bottom_row(32)

        def editor_placement():
            data = tomllib.loads(settings.read_text())
            overrides = data.get("projects", {}).get("overrides", {})
            return overrides.get(str(project.resolve()), {}).get("panel", {}).get("preferences", {}).get("editor", {}).get("location")

        command("drag id:extension-bar-editor id:extension-bar-git duration=320")
        assert editor_placement() is None
        bar_bounds = first("extension-bar")["bounds"]
        begin_edit(f'{round(bar_bounds["x"] + bar_bounds["width"] / 2)} '
                   f'{round(bar_bounds["y"] + bar_bounds["height"] / 2)}')
        command("click id:bar-scope-true")
        command("drag id:extension-bar-editor id:extension-bar-editor duration=320")
        assert editor_placement() is None
        command("drag id:extension-bar-editor id:drop-title-bar duration=320")
        until(lambda: editor_placement() == "title_bar")
        done_edit()
        assert first("extension-bar-editor")["bounds"]["y"] < 50
        command("key cmd-,")
        command('click id:"Extension Bar"')
        command("click id:customize-extension-bar")
        first("finish-extension-bar-edit")
        command("click id:extension-bar-density-Compact")
        command("key escape")
        check_bottom_row(27)
        assert editor_placement() == "title_bar"
        begin_edit()
        command("click id:bar-scope-true")
        command("drag id:extension-bar-editor id:drop-bar-trailing duration=320")
        until(lambda: editor_placement() == "leading")
        assert first("extension-bar-editor")["bounds"]["x"] > 900
        command("key cmd-alt-0")
        first("workspace-dashboard")
        command("down id:extension-bar-editor")
        command("move id:extension-bar-git")
        command("key escape")
        command("up id:extension-bar-git")
        assert shown("workspace-dashboard") and editor_placement() == "leading"
        command("key escape")
        until(lambda: not shown("finish-extension-bar-edit"))
        assert shown("workspace-dashboard")
        command("key escape")
        assert first("toggle-dashboard")["bounds"]["x"] < first("toggle-scratch")["bounds"]["x"]
        command("key cmd-,")
        command("click id:Interface")
        command('click id:"section-Action order"')
        command('click id:"title-action-Scratch Terminal-Earlier"')
        command("key escape")
        assert first("toggle-scratch")["bounds"]["x"] < first("toggle-dashboard")["bounds"]["x"]
        command("resize 340 450")
        command("click id:pinned-extension-overflow")
        command("click id:overflow-toggle-dashboard")
        first("workspace-dashboard")
        command("key escape")

        begin_edit()
        first("bar-choice-Position")
        first("bar-choice-Density")
        command("click id:bar-scope-true")
        command("drag id:extension-bar-editor id:drop-title-bar duration=320")
        until(lambda: editor_placement() == "title_bar")
        command("click id:pinned-extension-overflow")
        command("drag id:overflow-editor id:drop-bar-trailing duration=320")
        until(lambda: editor_placement() == "leading")
        done_edit()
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

        begin_edit()
        command("click id:bar-scope-true")
        command("drag id:extension-bar-editor id:drop-title-bar duration=320")
        until(lambda: editor_placement() == "title_bar")
        command("click id:extension-bar-git right")
        command('click role:menuitem label:"Move to Title Bar"')
        until(lambda: first("extension-bar-git")["bounds"]["y"] < 50)
        done_edit()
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
        git(root, "init", "--bare", "--initial-branch=x", str(remote))
        git(project, "add", "--all")
        git(project, "commit", "-m", "Popover fixture")
        git(project, "branch", "topic")
        git(project, "remote", "add", "origin", str(remote))
        git(project, "push", "-u", "origin", "x")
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
        assert git(remote, "show", "x:notes.txt") == "Pushed from Popover"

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
        assert git(project, "branch", "--show-current") == "x"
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

        # Global customization from a folder with a personal layout must start
        # from the application layout, without copying its pinned Git item.
        command("key escape")
        begin_edit()
        command("drag id:extension-bar-usage-limits id:drop-bar-trailing duration=320")
        done_edit()
        assert first("extension-bar-git")["bounds"]["y"] < 50
        linked = root / "Linked"
        git(project, "worktree", "add", "-b", "other", str(linked), "x")
        linked_workspace = wire.request("layout", {
            "action": "create_workspace", "root": str(linked),
        })["value"]["tree"]["active"]
        until(lambda: any("other" in element["label"] for element in shown("extension-bar-git")))
        command("click id:extension-bar-git")
        until(lambda: any(not element["disabled"] for element in shown("git-quick-branches")))
        assert first("extension-bar-usage-limits")["bounds"]["x"] > 900
        assert first("extension-bar-git")["bounds"]["y"] > 600
        assert git(linked, "branch", "--show-current") == "other"
        assert not shown("git-quick-result")
        command("key escape")
        # Hide every item locally, then recover only Git from the editor.
        global_before = tomllib.loads(settings.read_text())["extension_bar"]
        begin_edit()
        command("click id:bar-scope-true")
        for item in ("editor", "git", "usage-limits"):
            command(f"click id:extension-bar-{item} right")
            command('click role:menuitem label:"Hide from Bar"')
            until(lambda: not shown(f"extension-bar-{item}"))
        done_edit()
        assert not any(shown(f"extension-bar-{item}") for item in ("editor", "git", "usage-limits"))

        def edit_from_palette():
            command("key cmd-shift-p")
            until(lambda: command("find role:textinput within=command-palette")["elements"])
            command("type Customize Extension Bar")
            command("key enter")
            first("finish-extension-bar-edit")

            command("click id:bar-scope-true")

        edit_from_palette()
        command("click id:extension-bar-position-Hidden")
        until(lambda: not shown("extension-bar"))
        done_edit()
        edit_from_palette()
        command("click id:extension-bar-position-Bottom")
        command("drag id:palette-git id:drop-bar-trailing duration=320")
        first("extension-bar-git")
        done_edit()
        assert not shown("extension-bar-editor") and not shown("extension-bar-usage-limits")
        assert tomllib.loads(settings.read_text())["extension_bar"] == global_before
        wire.request("layout", {"action": "activate_workspace", "workspace": workspace})
        until(lambda: first("extension-bar-git")["bounds"]["y"] < 50)
        assert shown("extension-bar-editor") and shown("extension-bar-usage-limits")
        begin_edit()
        command("click id:bar-scope-true")
        command("down id:extension-bar-editor")
        command("move id:extension-bar-git")
        # A queued mouse-up must never apply a drag to the workspace selected mid-gesture.
        wire.request("layout", {"action": "activate_workspace", "workspace": linked_workspace})
        until(lambda: not shown("finish-extension-bar-edit"))
        command("up id:extension-bar-git")
        assert not shown("extension-bar-editor")
        begin_edit("id:extension-bar-git")
        command("click id:bar-scope-true")
        command("click id:reset-extension-bar")
        done_edit()
        assert shown("extension-bar-editor")
        assert first("extension-bar-usage-limits")["bounds"]["x"] > 900
        wire.request("layout", {"action": "activate_workspace", "workspace": workspace})
        until(lambda: first("extension-bar-editor")["bounds"]["y"] < 50)
        assert editor_placement() == "title_bar"
        live = wire.request("list")["value"]
        assert any(info["id"] == terminal["session"]["id"]
                   and info["pid"] == terminal["session"]["pid"] for info in live)
        # Reopen the same profile and exercise the saved non-default choice.
        window.disconnect()
        window = None
        wire.close()
        wire = None
        server.kill()
        server.wait(timeout=5)
        server = smoke.AppProcess(socket)
        window = smoke.Window(root, None)
        command = window.command
        command("resize 1200 700")
        first("extension-bar-git")
        command("click id:extension-bar-git")
        first("git-bar-status")
        assert not shown("git")
        print("Git click preferences, bar status, popover focus, PTY size, pinning, overflow and local Git actions passed.")
    finally:
        if window:
            window.disconnect()
        if wire:
            wire.close()
        server.terminate()


if __name__ == "__main__":
    main()
