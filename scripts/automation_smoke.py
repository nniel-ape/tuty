#!/usr/bin/env python3
"""Exercise the CLI and control events with the GUI closed."""
import json
from pathlib import Path
import shlex
import subprocess
import tempfile

from smoke import AppProcess, BIN, until


def main():
    root = Path(tempfile.mkdtemp(prefix="tuty-automation-", dir="/tmp"))
    root.chmod(0o700)
    print(f"Automation artifacts: {root}", flush=True)
    socket = root / "control.sock"
    server = AppProcess(socket)

    def cli(*args, json_result=False, expect_error=False):
        result = subprocess.run(
            [BIN / "tuty", "--socket", socket, *args, *(["--json"] if json_result else [])],
            text=True, capture_output=True, timeout=8,
        )
        if expect_error:
            assert result.returncode, result.stdout
            return result.stderr
        assert not result.returncode, (args, result.stderr)
        return json.loads(result.stdout) if json_result else result.stdout.strip()

    try:
        until(socket.exists)
        project = root / "Project"
        project.mkdir()
        workspace = cli("workspace", "create", str(project), json_result=True)
        cli("workspace", "rename", workspace, "Project alias")
        renamed = cli("tree", json_result=True)["tree"]["workspaces"][0]
        assert renamed["name"] == "Project alias" and Path(renamed["root"]).samefile(project)
        other = cli("tab", "new", "--workspace", workspace, "--name", "Shell", json_result=True)
        build = cli("terminal", "run", "printf 'HEADLESS_BUILD\n'; exec /bin/sh", "--workspace", workspace,
                    "--name", "Build", json_result=True)
        id = build["session"]["id"]
        surface = build["surface"]
        until(lambda: "HEADLESS_BUILD" in cli("session", "text", id))
        # The child uses inherited socket and session targeting, without the caller's flags.
        cli("session", "type", shlex.quote(str(BIN / "tuty")) + " session status 'Running tests'", "--id", id, "--enter")
        until(lambda: cli("tree", json_result=True)["activity"].get(id, {}).get("status") == "Running tests")
        cli("session", "progress", "43", "--id", id)
        cli("session", "notify", "Tests started", "--id", id)
        tabs = cli("tree", json_result=True)["tree"]["workspaces"][0]["tabs"]
        shell_tab = next(tab["id"] for tab in tabs if tab["left"] == other["surface"])
        cli("terminal", "move", "right", "--surface", surface, "--tab", shell_tab)
        tree = cli("tree", json_result=True)
        assert any(pane["id"] == surface and pane["session"] == id for pane in tree["surfaces"])
        assert tree["tree"]["workspaces"][0]["tabs"][0]["right"] == surface
        assert "HEADLESS_BUILD" in cli("session", "text", id)
        assert tree["activity"][id]["progress"] == 43
        assert tree["activity"][id]["notification"] == "Tests started"
        cli("session", "type", "exit 7", "--id", id, "--enter")

        def recorded_exit():
            batch = cli("events", "--once", "--after", "0", json_result=True)
            return batch if any(event["kind"] == "exited" and event["session"] == id for event in batch["events"]) else None
        batch = until(recorded_exit)
        assert not batch["missed"]
        assert any(event["kind"] == "exited" and event["session"] == id and
                   event["status"] == {"state": "exited", "code": 7} for event in batch["events"])
        assert any(event["kind"] == "activity" and event["session"] == id for event in batch["events"])
        assert any(event["kind"] == "layout" and event["surface"] == surface for event in batch["events"])
        assert "Exited" in cli("session", "type", "printf SHOULD_NOT_APPEAR", "--id", id, "--enter", expect_error=True)
        assert "SHOULD_NOT_APPEAR" not in cli("session", "text", other["session"]["id"])
        print(json.dumps({"passed": True, "artifacts": str(root), "events": batch["cursor"],
                          "moved_session": id, "exit_code": 7}, indent=2))
    finally:
        if server.poll() is None:
            server.terminate()
            server.wait(timeout=8)


if __name__ == "__main__":
    main()
