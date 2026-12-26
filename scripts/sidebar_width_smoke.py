#!/usr/bin/env python3
"""Verify sidebar width across window and app lifecycles in a private profile."""
import fcntl
from pathlib import Path
import shlex
import subprocess
import tempfile
import tomllib

from interaction_smoke import UI
from smoke import AppProcess, BIN, Wire, until


def main():
    # This guard runs before the app can open a window. The hidden path and
    # socket driver are compiled out of regular app builds.
    if b"TUTY_TEST_HIDDEN" not in (BIN / "tuty-app").read_bytes():
        raise RuntimeError("The sidebar smoke requires a driver-enabled Tuty app")
    with tempfile.TemporaryDirectory(prefix="tuty-sidebar-", dir="/tmp") as tmp:
        root = Path(tmp)
        home = root / "home"
        home.mkdir()
        settings = root / "settings.toml"
        settings.write_text("[terminal]\npadding = 17\n")
        control = root / "control.sock"
        env = {
            "HOME": str(home),
            "LANG": "en_US.UTF-8",
            "PATH": "/usr/bin:/bin",
            "SHELL": "/bin/sh",
            "TMPDIR": str(root),
            "TUTY_SESSION_BIN": str((BIN / "tuty-session").resolve()),
        }
        with (root / "app.log").open("w+") as log:
            def start():
                return AppProcess(control, env=env, stdout=log, stderr=subprocess.STDOUT)

            app, ui = None, None
            try:
                app = start()
                wire = Wire(control)
                try:
                    project = wire.request("layout", {
                        "action": "create_workspace", "root": str(home),
                    })["value"]["tree"]["active"]
                    pane = wire.request("launch", {
                        "workspace": project, "name": "Width fixture",
                        "placement": {"placement": "tab"}, "program": "/bin/sh", "args": [],
                    })["value"]
                finally:
                    wire.close()
                surface = pane["surface"]
                session = pane["session"]["id"]
                pid = pane["session"]["pid"]

                def width():
                    terminals = ui.by_id("terminal")
                    return terminals[0]["bounds"]["x"] if terminals else None

                def check_width(expected):
                    until(lambda: ui.ready(surface))
                    actual = width()
                    assert actual == expected, f"sidebar width was {actual}, expected {expected}"
                    ui.check_sidebar_header(padding=17)

                def check_session(marker, initialize=False):
                    wire = Wire(control)
                    try:
                        tree = wire.request("tree", {"revision": None})["value"]
                        assert next(s for s in tree["surfaces"] if s["id"] == surface)["session"] == session
                        saved = next(s for s in wire.request("list")["value"] if s["id"] == session)
                        assert saved["pid"] == pid and saved["status"]["state"] == "running"
                    finally:
                        wire.close()
                    output = root / marker
                    setup = "tuty_width_state=alive; " if initialize else ""
                    ui.type(setup + """printf '%s %s %s' "$TUTY_SESSION_ID" "$$" "$tuty_width_state" > """
                            + shlex.quote(str(output)))
                    expected = f"{session} {pid} alive"
                    until(lambda: output.exists() and output.read_text() == expected)

                def saved_width():
                    return tomllib.loads(settings.read_text()).get("interface", {}).get("sidebar_width")

                def restart():
                    ui.command("key cmd-q", allow_disconnect=True)
                    assert app.wait(timeout=8) == 0
                    ui.disconnect()
                    return start()

                ui = UI(root, None)
                check_width(220)
                check_session("before-restart", initialize=True)
                ui.command("drag id:sidebar-divider to 329 280 duration=200")
                committed = until(lambda: (x := width()) is not None and x > 320 and x)
                check_width(committed)
                app = restart()
                ui = UI(root, None)
                check_width(committed)
                check_session("after-restart")
                assert saved_width() == committed

                # Hold the writer's file lock so reopening definitely happens before the save.
                with settings.with_suffix(".toml.lock").open("a") as lock:
                    fcntl.flock(lock, fcntl.LOCK_EX)
                    ui.command("drag id:sidebar-divider to 378 280 duration=200")
                    reopened = until(lambda: (x := width()) is not None and x > 370 and x)
                    ui.close()
                    ui = UI(root, None)
                    check_width(reopened)
                    check_session("after-window-reopen")
                    assert saved_width() == committed
                until(lambda: saved_width() == reopened)

                ui.command("down id:sidebar-divider")
                ui.command("move 455 280")
                until(lambda: (x := width()) is not None and x > 440)
                ui.escape()
                ui.command("up 455 280")
                check_width(reopened)

                ui.command("resize 420 450")
                until(lambda: width() == 220)
                ui.check_sidebar_header(padding=17)
                ui.command("click id:sidebar-divider")
                ui.command("resize 1000 700")
                until(lambda: width() == reopened)
                check_width(reopened)

                ui.click("toggle-sidebar")
                until(lambda: width() == 0)
                ui.check_sidebar_header(padding=17)
                ui.click("toggle-sidebar")
                until(lambda: width() == reopened)
                ui.command("drag id:sidebar-divider to 25 280 duration=200")
                until(lambda: width() == 0)
                ui.check_sidebar_header(padding=17)
                ui.click("toggle-sidebar")
                until(lambda: width() == reopened)
                check_width(reopened)

                ui.command("key cmd-,")
                ui.click("General")
                until(lambda: ui.by_id("scroll-speed-increase"))
                ui.click("scroll-speed-increase")
                until(lambda: tomllib.loads(settings.read_text())["general"]["scroll_speed"] == 2)
                assert saved_width() == reopened
                ui.click("done-appearance")
                app = restart()
                ui = UI(root, None)
                check_width(reopened)
                check_session("after-preferences-restart")
                print(f"Sidebar width persisted through window reopen and app restart ({reopened:g} pt)")
            except Exception:
                log.seek(0)
                print(log.read(), end="")
                raise
            finally:
                if ui:
                    ui.disconnect()
                if app:
                    app.terminate()


if __name__ == "__main__":
    main()
