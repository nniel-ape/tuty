#!/usr/bin/env python3
"""Check late startup and terminal owner loss using a private hidden app."""
from contextlib import ExitStack
import json
import os
from pathlib import Path
import signal
import subprocess
import tempfile

from automation_smoke import process_exists, session_helper_pid
from interaction_smoke import UI
from smoke import AppProcess, BIN, Wire, until


def check(root):
    socket = root / "control.sock"
    helper = root / "helper"
    delay = root / "delay"
    fail = root / "fail"
    damage = root / "damage"
    finish = root / "finish"
    heartbeat = root / "heartbeat"
    helper.write_text(f"""#!/bin/sh
if test -f '{damage}'; then
    printf '{{' > "$2"
    exit 1
fi
for i in $(seq 1 200); do
    test -f '{delay}' || break
    sleep 0.1
done
if test -f '{fail}' || test -f '{delay}'; then exit 1; fi
exec '{BIN}/tuty-session' "$@"
""")
    helper.chmod(0o700)
    env = dict(PATH="/usr/bin:/bin", HOME=str(root), ZDOTDIR=str(root), SHELL="/bin/sh",
               TUTY_SESSION_BIN=str(helper))

    def start():
        return AppProcess(socket, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

    app = start()
    ui = old = None

    def restart_service():
        nonlocal app
        app.kill()
        app.wait(timeout=8)
        app = start()

    def capture(name):
        if directory := os.getenv("TUTY_RECOVERY_SHOTS"):
            ui.frame()
            ui.command(f"screenshot {Path(directory) / (name + '.png')}")

    def cli(*args, error=False):
        result = subprocess.run([BIN / "tuty", "--socket", socket, "--json", *args],
                                env=env, capture_output=True, timeout=9)
        assert bool(result.returncode) == error, args[:2]
        if not error and result.stdout.strip():
            return json.loads(result.stdout)

    def sessions():
        return cli("session", "list")

    def info(target):
        return next(s for s in sessions() if s["id"] == target)

    def binding(surface):
        return next(s.get("session") for s in cli("tree")["surfaces"] if s["id"] == surface)

    def pending():
        return json.loads((root / "layout.json").read_text()).get("pending_close", [])

    def events(target):
        return [e for e in cli("events", "--once", "--after", "0", "--kind", "started,exited")["events"]
                if e["session"] == target]

    try:
        workspace = cli("workspace", "new", str(root))
        new = ("session", "new", "--workspace", workspace)
        bad = root / "sessions" / "bad.json"
        bad.write_text("{")
        cli(*new, "--", str(root / "missing-executable"), error=True)
        surfaces = cli("tree")["surfaces"]
        assert not surfaces and not sessions()
        assert not cli("tree")["tree"]["workspaces"][0]["tabs"]
        damage.touch()
        cli(*new, "--", "/bin/sh", error=True)
        assert not cli("tree")["surfaces"] and not sessions()
        damage.unlink()
        damaged, = [path for path in bad.parent.glob("*.json") if path != bad]
        restart_service()
        assert not cli("tree")["surfaces"] and not sessions()
        assert damaged.read_text() == "{"
        print("Missing executable and corrupt launch rolled back across restart.", flush=True)
        assert bad.read_text() == "{"
        delay.touch()
        cli(*new, "--", "/bin/sh", error=True)
        late, = sessions()
        target = late["id"]
        surface, = cli("tree")["surfaces"]
        assert late["pid"] == 0 and not events(target)
        cli("terminal", "restore", "--surface", surface["id"], error=True)
        assert binding(surface["id"]) == target and len(sessions()) == 1
        delay.unlink()
        pid = until(lambda: info(target)["pid"])
        assert process_exists(pid) and info(target)["status"]["state"] == "running"
        assert cli("msg", "send", "--all", "Late startup")["queued"] == [target]
        cli("session", "type", r"printf '\033]9;4;1;37\007'", "--id", target, "--enter")
        until(lambda: cli("tree")["activity"].get(target, {}).get("progress") ==
              {"state": "normal", "percent": 37})
        cli("session", "type", "exit 7", "--id", target, "--enter")
        until(lambda: len(events(target)) == 2)
        started, exited = events(target)
        assert started["kind"] == "started" and started["pid"] == pid
        assert exited["kind"] == "exited" and info(target)["status"] == {"state": "exited", "code": 7}
        cli("msg", "send", "--to", target, "After exit", error=True)
        assert bad.read_text() == "{" and len(sessions()) == 1
        print("Headless late startup, PID, metadata, delivery and exit passed with corrupt sibling.", flush=True)

        delay.touch()
        fail.touch()
        cli(*new, "--", "/bin/sh", error=True)
        failed, = [s["id"] for s in sessions() if s["id"] != target]
        delay.unlink()
        until(lambda: info(failed)["status"]["state"] == "failed")
        until(lambda: events(failed))
        assert [e["kind"] for e in events(failed)] == ["exited"]
        fail.unlink()
        closed = cli("session", "close", "--target", failed, "--force")
        assert closed["closed"] == [failed] and not closed["pending"]
        until(lambda: failed not in pending())
        restart_service()
        assert {s["id"] for s in sessions()} == {target} and not pending()
        print("Failed delayed exec emitted no start and closed across restart.", flush=True)

        # A slow owner must not delay cancellation of a later tab in the batch.
        slow = [cli(*new, "--", "/bin/sleep", "60")["session"] for _ in range(4)]
        marker = root / "unexpected-batch-launch"
        delay.touch()
        cli(*new, "--", "/usr/bin/touch", str(marker), error=True)
        held, = [s["id"] for s in sessions() if s["pid"] == 0]
        batch = [s["id"] for s in slow] + [held]
        with ExitStack() as resume:
            for session in slow:
                owner = session_helper_pid(session)
                resume.callback(os.kill, owner, signal.SIGCONT)
                os.kill(owner, signal.SIGSTOP)
            targets = [arg for sid in batch for arg in ("--target", sid)]
            result = subprocess.run([BIN / "tuty", "--socket", socket, "--json",
                                     "session", "close", "--force", *targets],
                                    env=env, capture_output=True, timeout=9)
            delay.unlink()
            assert result.returncode and json.loads(result.stdout)["pending"] == batch
            assert all((bad.parent / (sid.replace("-", "") + ".discard")).exists() for sid in batch)
            until(lambda: info(held)["status"]["state"] != "running")
        until(lambda: not pending())
        until(lambda: all(not process_exists(s["pid"]) for s in slow))
        assert not marker.exists(), "closed batch started its delayed command"
        assert not any(e["kind"] == "started" for e in events(held))
        restart_service()
        assert {s["id"] for s in sessions()} == {target}
        print("Batch cancelled the delayed command before waiting for slow owners.", flush=True)

        marker = root / "unexpected-launch"
        delay.touch()
        cli(*new, "--", "/usr/bin/touch", str(marker), error=True)
        held, = [s["id"] for s in sessions() if s["id"] != target]
        assert info(held)["pid"] == 0
        cli("session", "close", "--target", held, "--force", error=True)
        assert held in pending()
        restart_service()
        assert held in pending() and all(s.get("session") != held for s in cli("tree")["surfaces"])
        delay.unlink()
        until(lambda: held not in pending())
        held_record = json.loads((bad.parent / (held.replace("-", "") + ".json")).read_text())
        assert held_record["unstarted"] and held_record["info"]["pid"] == 0
        assert not marker.exists() and not any(e["kind"] == "started" for e in events(held))
        restart_service()
        assert {s["id"] for s in sessions()} == {target} and not pending()
        assert not list(bad.parent.glob(held.replace("-", "") + ".*"))
        assert not marker.exists() and damaged.read_text() == bad.read_text() == "{"
        print("Held launch cancelled before exec across restart.", flush=True)

        # Leave one failed, unclosed placeholder bound during the next restart.
        delay.touch()
        fail.touch()
        cli(*new, "--", "/bin/sh", error=True)
        stale, = [s["id"] for s in sessions() if s["id"] != target]
        delay.unlink()
        until(lambda: info(stale)["status"]["state"] == "failed")
        assert info(stale)["pid"] == 0
        fail.unlink()

        # A timed-out New Tab must report the uncertain launch truthfully.
        # Restart during that launch. Only the owned placeholder should survive.
        delay.touch()
        wire = Wire(socket)
        try:
            wire.request("layout", dict(action="set_workspace_collapsed",
                                        workspace=workspace, collapsed=True))
            try:
                wire.request("new_terminal_tab", dict(workspace=workspace))
            except AssertionError as error:
                assert "startup could not be confirmed" in error.args[0]["value"]["message"]
            else:
                raise AssertionError("unconfirmed New Tab claimed success")
        finally:
            wire.close()
        delayed, = [s["id"] for s in sessions() if s["id"] not in (target, stale)]
        assert info(delayed)["pid"] == 0 and not events(delayed)
        restart_service()
        assert {s["id"] for s in sessions()} == {target, delayed}
        assert not list(bad.parent.glob(stale.replace("-", "") + ".*"))
        assert info(delayed)["pid"] == 0 and not events(delayed)
        delay.unlink()
        until(lambda: events(delayed))
        started, = events(delayed)
        assert started["kind"] == "started" and started["pid"] == info(delayed)["pid"] > 1
        cli("session", "type", "exit", "--id", delayed, "--enter")
        until(lambda: len(events(delayed)) == 2)
        print("Delayed New Tab error, stale PID zero cleanup and startup across restart passed.", flush=True)

        nested = root / "nested"
        nested.mkdir()
        gone = cli(*new, "--cwd", str(nested), "--", "/bin/sleep", "2")
        os.kill(session_helper_pid(gone["session"]), signal.SIGKILL)
        until(lambda: not process_exists(gone["session"]["pid"]))
        restart_service()
        assert binding(gone["surface"]) is None
        assert gone["session"]["id"] not in {s["id"] for s in sessions()}
        ui = UI(root, None)
        until(lambda: ui.ready(gone["surface"]))
        fresh = binding(gone["surface"])
        assert fresh and fresh != gone["session"]["id"]
        assert Path(info(fresh)["cwd"]).resolve() == nested.resolve()
        assert ui.by_id("restored-" + gone["surface"])
        capture("auto-restore")
        ui.close()
        ui = None
        print("Absent child automatically replaced in saved cwd with new ID and notice.", flush=True)

        writer = f"trap '' HUP; while ! test -f {finish}; do echo x >> {heartbeat}; sleep 0.1; done"
        launch = cli(*new, "--cwd", str(nested), "--", "/bin/sh", "-c", writer)
        old = launch["session"]
        surface = launch["surface"]
        until(lambda: heartbeat.exists() and heartbeat.stat().st_size)
        owner = session_helper_pid(old)
        os.kill(owner, signal.SIGSTOP)
        try:
            ui = UI(root, None)
            until(lambda: ui.by_id("reconnect"))
            assert not ui.by_id("restart-" + surface)
            capture("transient")
            assert binding(surface) == old["id"]
        finally:
            os.kill(owner, signal.SIGCONT)
        ui.click("reconnect")
        until(lambda: ui.ready(surface))
        assert binding(surface) == old["id"]
        print("Paused owner reconnected without replacement.", flush=True)
        os.kill(session_helper_pid(old), signal.SIGKILL)
        size = heartbeat.stat().st_size
        until(lambda: heartbeat.stat().st_size > size)
        until(lambda: info(old["id"])["status"]["state"] == "failed")
        restart = "restart-" + surface
        until(lambda: ui.by_id(restart))
        assert "may still be running" in ui.by_id("exit-" + surface)[0]["label"]
        capture("owner-lost")
        cli("session", "terminate", old["id"], error=True)
        cli("session", "close", "--target", old["id"], error=True)
        assert binding(surface) == old["id"] and old["id"] not in pending()
        ui.command("key cmd-w")
        until(lambda: ui.by_id("cancel-close") and ui.by_id("cancel-close")[0]["focused"])
        capture("cancel-close")
        ui.command("key enter")
        until(lambda: not ui.by_id("cancel-close"))
        assert binding(surface) == old["id"] and old["id"] not in pending()
        ui.disconnect()
        ui = None
        restart_service()
        assert binding(surface) == old["id"] and info(old["id"])["pid"] == old["pid"]
        ui = UI(root, None)
        until(lambda: ui.by_id(restart))
        assert "may still be running" in ui.by_id("exit-" + surface)[0]["label"]
        capture("owner-lost-reopened")
        ui.click(restart)
        until(lambda: ui.ready(surface))
        replacement = binding(surface)
        assert replacement != old["id"] and old["id"] in pending()
        assert Path(info(replacement)["cwd"]).resolve() == nested.resolve()
        capture("replacement")
        assert process_exists(old["pid"])
        cli("session", "type", f"touch {root}/stale", "--id", old["id"], "--enter", error=True)
        ui.type(f"touch {root}/typed")
        until(lambda: (root / "typed").exists())
        assert not (root / "stale").exists()
        finish.touch()
        until(lambda: old["id"] not in pending())
        assert binding(surface) == replacement
        ui.type("exit 4")
        until(lambda: ui.by_id(restart))
        assert ui.by_id("exit-" + surface)[0]["label"] == "Exited (4)"
        capture("exit")
        print("Hidden PTY loss, cancel, restart, cwd, stale input, pending cleanup and ordinary exit passed.")
    finally:
        finish.touch()
        fail.touch()
        delay.unlink(missing_ok=True)
        if ui:
            ui.disconnect()
        app.terminate()
        if old:
            until(lambda: not process_exists(old["pid"]))


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(dir="/tmp") as directory:
        check(Path(directory))
