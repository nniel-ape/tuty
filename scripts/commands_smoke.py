#!/usr/bin/env python3
"""Exercise trusted config, exit hooks and native command shortcuts."""
import json
from pathlib import Path
import subprocess
import tempfile

from smoke import AppProcess, BIN, Window, Wire, until


def main():
    root = Path(tempfile.mkdtemp(prefix="tuty-commands-", dir="/tmp"))
    root.chmod(0o700)
    print(f"Command artifacts: {root}", flush=True)
    (root / "Alpha").mkdir()
    (root / "Beta").mkdir()
    hooked = root / "hook.json"
    hook = root / "record_hook.py"
    hook.write_text(
        "import os\n"
        "from pathlib import Path\n"
        f"target = Path({str(hooked)!r})\n"
        "temporary = target.with_suffix('.tmp')\n"
        "temporary.write_text(os.environ['TUTY_EVENT_JSON'])\n"
        "temporary.replace(target)\n"
    )
    config = root / "trusted.toml"
    original = f"""
palette_shortcut = "cmd-shift-l"

[[commands]]
id = "user.print-root"
title = "Print project root"
program = "/bin/pwd"
shortcut = "cmd-shift-r"

[[hooks]]
id = "record-exit"
on = "exited"
program = "/usr/bin/python3"
args = [{json.dumps(str(hook))}]
"""
    config.write_text(original)
    # A config file inside the project is ordinary project content.
    (root / "Alpha" / "config.toml").write_text('[[commands]]\nid="user.project"\ntitle="Invalid project config"\n')
    socket = root / "control.sock"
    (root / "config.toml").write_text(original)
    unconfigured = AppProcess(socket)
    try:
        until(socket.exists)
        result = subprocess.check_output([BIN / "tuty", "--socket", socket, "commands", "--json"], text=True)
        assert not json.loads(result)["commands"], "socket directory implicitly trusted"
    finally:
        unconfigured.terminate()
        unconfigured.wait(timeout=8)
    server = AppProcess(socket, config=config)
    window = None

    def cli(*args, json_result=False, invalid=False):
        result = subprocess.run(
            [BIN / "tuty", "--socket", socket, *args, *(["--json"] if json_result else [])],
            text=True, capture_output=True, timeout=8,
        )
        if invalid:
            assert result.returncode, result.stdout
            return result.stderr
        assert not result.returncode, (args, result.stderr)
        return json.loads(result.stdout) if json_result else result.stdout.strip()

    def sessions():
        return {item["id"]: item for item in cli("session", "list", json_result=True)}

    def next_session(previous, expected_root):
        fresh = until(lambda: [id for id in sessions() if id not in previous])
        assert len(fresh) == 1, fresh
        id = fresh[0]
        until(lambda: str(expected_root.resolve()) in cli("session", "text", id))
        return id

    try:
        until(socket.exists)
        alpha = cli("workspace", "create", str(root / "Alpha"), json_result=True)
        beta = cli("workspace", "create", str(root / "Beta"), json_result=True)
        commands = cli("commands", json_result=True)
        assert [item["id"] for item in commands["commands"]] == ["user.print-root"]
        config.write_text(original + '\n[[commands]]\nid="user.print-root"\ntitle="Duplicate"\nprogram="/bin/pwd"\n')
        assert "duplicate command" in cli("reload-config", invalid=True)
        assert cli("commands", json_result=True) == commands
        for chord in (
            "secondary-q", "cmd-a", "cmd-alt-left", "cmd-alt-right", "cmd-alt-up", "cmd-alt-down",
            "cmd-ctrl-s", "cmd-alt-w", "cmd-shift-enter", "cmd-9", "cmd-f", "cmd-ctrl-up",
        ):
            config.write_text(original.replace("cmd-shift-r", chord))
            assert "conflicts" in cli("reload-config", invalid=True)
            assert cli("commands", json_result=True) == commands
        config.write_text(original)
        assert cli("reload-config", json_result=True)["revision"] == commands["revision"] + 1
        launched = cli("run", "user.print-root", "--workspace", alpha, json_result=True)
        headless = launched["session"]["id"]
        assert next_session({}, root / "Alpha") == headless
        until(hooked.exists)
        event = json.loads(hooked.read_text())
        assert event["kind"] == "exited" and event["session"] == headless and event["workspace"] == alpha

        cli("terminal", "run", "true", "--workspace", beta)
        cli("workspace", "select", alpha)
        window = Window(root, None)
        until(lambda: window.command("find id:sidebar-actions")["elements"])
        assert not window.command("find id:open-palette")["elements"]
        old = sessions()
        window.command("key cmd-shift-p")
        assert not window.command("find role:textinput within=command-palette")["elements"]
        window.command("key cmd-shift-l")
        until(lambda: window.command("find role:textinput within=command-palette")["elements"])
        # An external selection during a search must not change its originating root.
        cli("workspace", "select", beta)
        window.command("type Print project root")
        window.command("key enter")
        from_palette = next_session(old, root / "Alpha")
        old = sessions()
        until(lambda: not window.command("find id:switching-terminal")["elements"])
        window.command("key cmd-shift-r")
        from_shortcut = next_session(old, root / "Alpha")

        def recent_is_first(title="Print project root", selected=False):
            elements = window.command("find role:listboxoption within=command-palette")["elements"]
            return bool(elements and elements[0]["label"] == title
                        and elements[0]["selected"] == selected)

        window.command("key cmd-shift-l")
        until(recent_is_first)
        window.command("key escape")
        window.close()
        window = None
        assert server.poll() is None
        window = Window(root, None)
        window.command("key cmd-shift-l")
        until(recent_is_first)
        window.command("key escape")
        window.command("key cmd-q", allow_disconnect=True)
        assert server.wait(timeout=8) == 0
        assert json.loads((root / "command-history.json").read_text())["tuty_recent_commands"].count(
            "user:user.print-root"
        ) == 1
        window.disconnect()
        window = None
        server = AppProcess(socket, config=config)
        window = Window(root, None)
        until(lambda: window.command("find id:sidebar-actions")["elements"])
        window.command("key cmd-shift-l")
        until(recent_is_first)
        window.command("key escape")
        window.command("click id:new-tab")
        menu_item = 'role:menuitem label:"New Terminal Tab"'
        until(lambda: window.command("find " + menu_item)["elements"])
        old = sessions()
        window.command("click " + menu_item)
        created, = until(lambda: sessions().keys() - old.keys())
        until(lambda: not window.command("find id:switching-terminal")["elements"])
        window.command("key cmd-shift-l")
        until(lambda: recent_is_first("New terminal tab"))
        window.command("key enter")
        until(lambda: recent_is_first("New terminal tab"))
        assert not sessions().keys() - old.keys() - {created}
        window.command("type Print project root")
        until(lambda: recent_is_first(selected=True))

        window.command("key escape")
        workspace_window, = window.command("windows")["windows"]
        wire = Wire(socket)
        try:
            wire.request("open_window", {"session": from_shortcut})
        finally:
            wire.close()

        def dedicated_window():
            return next((item for item in window.command("windows")["windows"]
                         if item["id"] != workspace_window["id"]), None)

        terminal_window = until(dedicated_window)
        window.command(f'target {terminal_window["id"]}')
        until(lambda: window.command("find id:reconnect")["elements"])
        window.command("click id:reconnect")
        window.command(f'target {workspace_window["id"]}')
        window.command("key cmd-shift-l")
        until(lambda: recent_is_first("Reconnect"))
        window.command("key escape")
        window.command(f'target {terminal_window["id"]}')
        old = sessions()
        window.command("key cmd-t")
        until(lambda: sessions().keys() - old.keys())
        window.command(f'target {workspace_window["id"]}')
        window.command("key cmd-shift-l")
        until(lambda: recent_is_first("New terminal tab"))

        print(json.dumps({"passed": True, "artifacts": str(root), "headless": headless,
                          "palette": from_palette, "shortcut": from_shortcut,
                          "project_root": str((root / "Alpha").resolve())}, indent=2))
    except Exception:
        if window is not None and window.process.poll() is None:
            window.command("screenshot " + str(root / "failed.png"))
        raise
    finally:
        if window is not None:
            window.disconnect()
        if server.poll() is None:
            server.terminate()
            server.wait(timeout=8)


if __name__ == "__main__":
    main()
