#!/usr/bin/env python3
"""Check row defaults, personal overrides and filtered keyboard resets."""
import os
from pathlib import Path
import tempfile
import tomllib

from smoke import AppProcess, Window, Wire, until


def main():
    root = Path(tempfile.mkdtemp(prefix="tuty-preferences-", dir="/tmp"))
    print(f"Preferences screenshots: {root}", flush=True)
    project = root / "Project"
    project.mkdir()
    settings = root / "settings.toml"
    settings.write_text("""
[appearance]
theme = "light"
dark = "Tuty Aubergine"
[terminal]
blink = true
padding = 17
[extensions]
usage-limits = false
[keybindings.commands]
OpenEditor = "cmd-alt-7"
NewTab = "cmd-alt-8"
""")
    codex = root / "codex" / "config.toml"
    codex.parent.mkdir()
    original = b'[tui]\nterminal_title = ["thread-name", "project"] # keep\n'
    codex.write_bytes(original)
    server = AppProcess(root / "control.sock", env=dict(os.environ, CODEX_HOME=str(root / "codex")))
    window = None
    try:
        wire = Wire(root / "control.sock")
        try:
            wire.request("layout", {"action": "create_workspace", "root": str(project)})
        finally:
            wire.close()
        window = Window(root, None)
        command = window.command

        def shown(identifier):
            return command(f'find id:"{identifier}"')["elements"]

        def saved():
            return tomllib.loads(settings.read_text())

        def search(query):
            command("key cmd-f")
            command("type " + query)
            command("frame 3")

        def shot(name):
            command("frame 3")
            command(f"screenshot {root / name}.png")

        command("resize 1080 800")
        command("key cmd-,")
        command("click id:Appearance")
        until(lambda: shown("reset-theme"))
        assert shown("reset-dark-theme") and not shown("reset-light-theme")
        shot("appearance")
        command("click id:reset-dark-theme")
        until(lambda: saved()["appearance"]["dark"] == "Tuty Dark")
        assert saved()["appearance"]["theme"] == "light"
        assert not shown("reset-dark-theme")
        shot("theme-reset")
        command("click id:Workspaces")
        until(lambda: shown("project-git-Enabled"))
        assert not shown("inherit-git")
        command("click id:project-git-Enabled")
        command("click id:project-bar-Right")
        until(lambda: shown("inherit-git") and shown("inherit-extension-bar"))
        shot("overrides")
        command("click id:inherit-git")
        until(lambda: not shown("inherit-git"))

        def personal():
            return next(iter(saved()["projects"]["overrides"].values()))

        until(lambda: personal().get("position") == "right" and "git" not in personal()["enabled"])
        assert not saved()["extensions"]["usage-limits"]
        search("action order")
        command("click id:title-action-Dashboard-Later")
        until(lambda: shown("reset-dashboard"))
        command("click id:reset-dashboard")
        until(lambda: not shown("reset-dashboard"))
        search("terminal_title")
        until(lambda: shown("codex-title-spinner"))
        assert codex.read_bytes() == original
        shot("codex-title")
        command("click id:codex-title-spinner")
        until(lambda: codex.read_bytes() == original.replace(b'["thread', b'["spinner", "thread'))
        until(lambda: shown("codex-title-spinner"))
        command("click id:codex-title-spinner")
        until(lambda: codex.read_bytes() == original)
        until(lambda: shown("codex-title-spinner"))
        external = original + b"# external edit\n"
        codex.write_bytes(external)
        command("click id:codex-title-spinner")
        until(lambda: shown("codex-title-error"))
        shot("codex-conflict")
        assert codex.read_bytes() == external
        command("click id:reload-codex-title")
        until(lambda: shown("codex-title-spinner"))
        search("motion")
        until(lambda: shown("working-motion-None"))
        command("click id:working-motion-None")
        command("click id:waiting-motion-Sweep")
        until(lambda: saved()["agents"]["waiting_motion"] == "sweep")
        assert "focus" not in saved()["agents"]
        assert saved()["agents"]["working_motion"] == "none"
        shot("motion")
        command("click id:reset-working-motion")
        until(lambda: saved()["agents"]["working_motion"] == "sweep")
        assert saved()["agents"]["waiting_motion"] == "sweep"
        command("click id:reset-waiting-motion")
        until(lambda: saved()["agents"]["waiting_motion"] == "pulse")
        command("click id:working-motion-Pulse")
        until(lambda: saved()["agents"]["working_motion"] == "pulse")
        search("status colors")
        command("click id:agent-0-Neutral")
        command("click id:agent-1-Hidden")
        command("click id:reset-working")
        until(lambda: saved()["agents"]["modes"][:2] == ["colored", "hidden"])
        assert shown("reset-waiting-for-input")
        shot("agent")
        command("click id:agent-defaults")
        until(lambda: saved()["agents"]["modes"] == ["colored"] * 4)
        assert saved()["agents"]["working_motion"] == "sweep"
        assert saved()["agents"]["colors"][0] == 0x508ac9
        command("key cmd-f")
        command("key backspace")
        until(lambda: shown("Keybindings"))
        command("click id:Keybindings")
        search("Open editor")
        command("click id:reset-shortcut-OpenEditor")
        until(lambda: saved()["keybindings"]["commands"] == {"NewTab": "cmd-alt-8"})
        command("key cmd-f")
        command("key backspace")
        until(lambda: shown("General"))
        command("click id:General")
        command("click id:scroll-speed-increase")
        until(lambda: shown("reset-scroll-speed"))
        command("click id:reset-scroll-speed")
        until(lambda: saved()["general"]["scroll_speed"] == 1)
        command("resize 320 520")
        until(lambda: shown("settings-sections"))
        search("blink")
        reset = "reset-blink-cursor"
        bounds = until(lambda: shown(reset))[0]["bounds"]
        assert 0 <= bounds["x"] < bounds["x"] + bounds["width"] <= 320
        shot("compact")
        for _ in range(12):
            if shown(reset)[0]["focused"]:
                break
            command("key tab")
        assert shown(reset)[0]["focused"]
        command("key enter")
        until(lambda: not shown(reset) and not saved()["terminal"]["blink"])
        assert saved()["terminal"]["padding"] == 17 and personal()["position"] == "right"
        shot("compact-reset")

        def focused(identifier):
            return any(element["focused"] for element in shown(identifier))

        def filtered_settings_ready():
            # GPUI removes the confirmation before restoring keyboard focus.
            return (not shown("confirm-reset") and shown("help-blink-cursor")
                    and focused("settings-search"))

        until(filtered_settings_ready)
        command("click id:reset-appearance")
        until(lambda: focused("cancel-reset"))
        command("key escape")
        until(filtered_settings_ready)
        assert saved()["terminal"]["padding"] == 17
        command("click id:reset-appearance")
        until(lambda: focused("cancel-reset"))
        command("key tab")
        until(lambda: focused("confirm-reset"))
        command("key enter")
        until(lambda: saved()["terminal"]["padding"] == 8)
        assert not saved()["projects"]["overrides"]
        until(filtered_settings_ready)
        assert codex.read_bytes() == external
        shot("reset-all")
        command("key escape")
        until(lambda: not shown("appearance-settings"))
        print("Preferences smoke passed")
    finally:
        if window:
            window.disconnect()
        server.terminate()


if __name__ == "__main__":
    main()
