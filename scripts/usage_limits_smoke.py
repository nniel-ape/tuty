#!/usr/bin/env python3
"""Exercise the Usage Limits popover with a fake Codex app server."""
import os
from pathlib import Path
from subprocess import TimeoutExpired
import sys
import tempfile
import tomllib

from smoke import AppProcess, Window, Wire, until


def fixture(root, *, failed=False, held=False, reset_after=None):
    calls = root / "calls"
    low = root / "low"
    signed_out = root / "signed-out"
    transient = root / "transient"
    hold_success = root / "hold-success"
    reset_once = root / "reset-once"
    if reset_after is not None:
        reset_once.write_text(str(reset_after))
    if failed:
        transient.touch()
    if failed or held:
        hold_success.touch()
    home = root / "home"
    home.mkdir(mode=0o700)
    codex_home = root / "codex-home"
    codex_home.mkdir(mode=0o700)
    provider_tmp = root / "tmp"
    provider_tmp.mkdir(mode=0o700)
    codex = root / "codex"
    codex.write_text(f"#!{sys.executable}\n" + """
import json
import os
from pathlib import Path
import sys
import time

assert sys.argv[1:] == ["app-server", "--listen", "stdio://"]
for line in sys.stdin:
    message = json.loads(line)
    match message["method"]:
        case "initialize":
            with open(os.environ["TUTY_TEST_CODEX_CALLS"], "a") as calls:
                calls.write(f"{os.getpid()}\\n")
            result = {}
        case "initialized":
            continue
        case "account/read":
            result = {"account": None if os.path.exists(os.environ["TUTY_TEST_CODEX_SIGNED_OUT"])
                      else {"type": "chatgpt"}}
        case "account/rateLimits/read":
            failed = Path(os.environ["TUTY_TEST_CODEX_TRANSIENT"])
            if failed.exists():
                failed.unlink()
                print(json.dumps({"id": message["id"], "error": {"code": -32000}}), flush=True)
                continue
            hold_success = Path(os.environ["TUTY_TEST_CODEX_HOLD_SUCCESS"])
            hold_deadline = time.monotonic() + 8
            while hold_success.exists() and time.monotonic() < hold_deadline:
                time.sleep(0.01)
            reset_once = Path(os.environ["TUTY_TEST_CODEX_RESET_ONCE"])
            reset_after = int(reset_once.read_text()) if reset_once.exists() else 3600
            reset_once.unlink(missing_ok=True)
            result = {"rateLimits": {"primary": {
                "usedPercent": 95 if os.path.exists(os.environ["TUTY_TEST_LOW"]) else 25, "windowDurationMins": 300,
                "resetsAt": int(time.time()) + reset_after,
            }}}
        case method:
            raise AssertionError(method)
    print(json.dumps({"id": message["id"], "result": result}), flush=True)
""")
    codex.chmod(0o700)
    return AppProcess(root / "control.sock", env=dict(
        os.environ, PATH=f"{root}:/usr/bin:/bin", SHELL="/bin/sh",
        HOME=str(home), CFFIXED_USER_HOME=str(home), CODEX_HOME=str(codex_home),
        TMPDIR=str(provider_tmp),
        TUTY_TEST_CODEX_TRANSIENT=str(transient),
        TUTY_TEST_CODEX_HOLD_SUCCESS=str(hold_success),
        TUTY_TEST_CODEX_RESET_ONCE=str(reset_once),
        TUTY_TEST_LOW=str(low),
        TUTY_TEST_CODEX_CALLS=str(calls),
        TUTY_TEST_CODEX_SIGNED_OUT=str(signed_out),
    ))


def main():
    with tempfile.TemporaryDirectory(prefix="tuty-usage-limits-", dir="/tmp") as directory:
        root = Path(directory)
        shots = Path(tempfile.mkdtemp(prefix="tuty-usage-shots-", dir="/tmp"))
        print(f"Usage screenshots: {shots}", flush=True)
        (root / "settings.toml").write_text(
            '[extension_bar]\norder = ["usage-limits", "git", "editor"]\n')
        calls = root / "calls"
        low = root / "low"
        signed_out = root / "signed-out"
        server = fixture(root)
        window = None
        try:
            window = Window(root, None)
            command = window.command

            def shown(identifier):
                return command(f'find id:"{identifier}"')["elements"]

            def count():
                return len(calls.read_text().splitlines()) if calls.exists() else 0

            def result(expected):
                until(lambda: count() >= expected)
                def refreshed():
                    command("frame 1")
                    return any(not element["disabled"]
                               for element in shown("usage-limits-refresh"))

                try:
                    until(refreshed)
                except AssertionError as error:
                    raise AssertionError({
                        "calls": count(),
                        "panel": shown("usage-limits-panel"),
                        "refresh": shown("usage-limits-refresh"),
                        "limit": shown("Primary"),
                        "overflow_item": shown("overflow-usage-limits"),
                    }) from error
                command("frame 3")
                assert count() == expected
                rows = shown("Primary")
                assert any(row["label"] == "5h, 75% left" for row in rows), rows

            button = "extension-bar-usage-limits"
            assert count() == 0
            until(lambda: shown(button))
            command(f"click id:{button} right")
            command('click role:menuitem label:"Customize Extension Bar…"')
            until(lambda: shown("finish-extension-bar-edit"))
            command(f"click id:{button}")
            command("click 500 100")
            command(f"down id:{button}")
            command("move id:drop-bar-trailing")
            command("key escape")
            command("up id:drop-bar-trailing")
            command("click id:finish-extension-bar-edit")
            assert not shown("usage-limits-panel")
            assert count() == 0
            command(f"click id:{button}")
            result(1)
            command("click id:usage-limits-refresh")
            result(2)
            command("key escape")
            until(lambda: not shown("usage-limits-panel"))
            command(f"click id:{button}")
            result(3)
            command("key escape")

            command(f"click id:{button} right")
            command('move role:menuitem label:"Display"')
            until(lambda: command('find role:menuitem label:"Icon & Status"')["elements"])
            command('click role:menuitem label:"Icon & Status"')
            until(lambda: any("5h 75% remaining" in element["label"] for element in shown(button)))
            assert count() == 3

            command(f"click id:{button} right")
            command('move role:menuitem label:"Display"')
            until(lambda: command('find role:menuitem label:"Text"')["elements"])
            command('click role:menuitem label:"Text"')
            until(lambda: any("5h 75% remaining" in element["label"] for element in shown(button)))
            assert count() == 3

            command(f"click id:{button} right")
            command('move role:menuitem label:"Display"')
            until(lambda: command('find role:menuitem label:"Indicator"')["elements"])
            command('click role:menuitem label:"Indicator"')
            until(lambda: shown("bar-progress-usage-limits"))
            assert count() == 3

            command(f"click id:{button} right")
            command('move role:menuitem label:"Display"')
            until(lambda: command('find role:menuitem label:"Icon & Badge"')["elements"])
            command('click role:menuitem label:"Icon & Badge"')
            until(lambda: not shown("bar-progress-usage-limits"))
            assert count() == 3

            def preferences():
                return tomllib.loads((root / "settings.toml").read_text())

            def warning(action):
                command("key cmd-,")
                command("key cmd-f")
                command("type low quota")
                until(lambda: shown(action))
                if action.startswith("reset"):
                    command(f"screenshot {shots / 'threshold.png'}")
                command(f"click id:{action}")
                command("key escape")

            signed_out.touch()
            command(f"click id:{button}")
            until(lambda: any("codex login" in e["label"] for e in shown(button)))
            assert count() == 4
            command("key escape")
            signed_out.unlink()
            low.touch()
            command(f"click id:{button}")
            until(lambda: any("5h 5% remaining" in e["label"] for e in shown(button)))
            command("key escape")
            command(f"click id:{button} right")
            command('move role:menuitem label:"Visibility"')
            until(lambda: command('find role:menuitem label:"On Attention"')["elements"])
            command('click role:menuitem label:"On Attention"')
            until(lambda: not shown(button))
            warning("low-quota-warning-increase")
            until(lambda: shown(button))
            until(lambda: preferences()["usage_limits"]["warning_threshold"] == 5)
            warning("reset-low-quota-warning")
            until(lambda: not shown(button))
            until(lambda: preferences()["usage_limits"]["warning_threshold"] == 0)
            warning("low-quota-warning-increase")
            until(lambda: shown(button))
            assert count() == 5
            command(f"screenshot {shots / 'attention.png'}")

            signed_out.touch()
            command(f"click id:{button}")
            until(lambda: not shown(button))
            assert count() == 6
            command("key cmd-,")
            command("click id:Extensions")
            command("click id:enabled-usage-limits")
            command("key escape")
            until(lambda: not preferences()["extensions"]["usage-limits"])
            warning("reset-low-quota-warning")
            until(lambda: preferences()["usage_limits"]["warning_threshold"] == 0)
            assert not preferences()["extensions"]["usage-limits"]
            assert not shown(button) and count() == 6
            print("Usage Limits popover smoke passed")
        finally:
            if window:
                window.disconnect()
            if server.poll() is None:
                server.terminate()
                try:
                    server.wait(timeout=8)
                except TimeoutExpired:
                    server.kill()
                    server.wait(timeout=8)


def retry_smoke():
    with tempfile.TemporaryDirectory(prefix="tuty-usage-retry-", dir="/tmp") as directory:
        root = Path(directory)
        shots = Path(tempfile.mkdtemp(prefix="tuty-usage-retry-shots-", dir="/tmp"))
        (root / "settings.toml").write_text(
            '[extension_bar]\norder = ["usage-limits", "git", "editor"]\n'
            '[extension_bar.preferences.usage-limits]\n'
            'display = "status"\nlocation = "leading"\nvisibility = "always"\n')
        calls = root / "calls"
        transient = root / "transient"
        hold_success = root / "hold-success"
        server = fixture(root, failed=True)
        window = None
        try:
            window = Window(root, None)
            button = "extension-bar-usage-limits"

            def shown(identifier):
                return window.command(f"find id:{identifier}")["elements"]

            def status(fragment, timeout=8):
                def ready():
                    window.command("frame 1")
                    return any(fragment in e["label"] for e in shown(button))
                until(ready, timeout)

            def count():
                return len(calls.read_text().splitlines()) if calls.exists() else 0

            status("Could not read Codex subscription limits")
            assert 1 <= count() <= 2
            hold_success.unlink()
            status("5h 75% remaining")
            assert count() == 2

            window.command(f"click id:{button} right")
            window.command('move role:menuitem label:"Display"')
            until(lambda: window.command('find role:menuitem label:"Icon & Badge"')["elements"])
            window.command('click role:menuitem label:"Icon & Badge"')
            (root / "low").touch()
            hold_success.touch()
            transient.touch()
            status("Stale · Codex · 5h 75% remaining", 68)
            assert 3 <= count() <= 4
            window.command("screenshot " + str(shots / "stale-badge.png"))
            window.command(f"click id:{button}")
            until(lambda: any(e["label"] == "5h, ~75% left" for e in shown("Primary")))
            window.command("screenshot " + str(shots / "stale-panel.png"))
            window.command("key escape")
            until(lambda: not shown("usage-limits-panel"))
            hold_success.unlink()
            status("5h 5% remaining")
            assert count() == 4
            print(f"Usage Limits fallback and retry smoke passed. Screenshots in {shots}")
        finally:
            if window:
                window.disconnect()
            if server.poll() is None:
                server.terminate()


def shared_requests_smoke():
    with tempfile.TemporaryDirectory(prefix="tuty-usage-shared-", dir="/tmp") as directory:
        root = Path(directory)
        settings = root / "settings.toml"
        settings.write_text(
            '[extension_bar.preferences.usage-limits]\n'
            'display = "badge"\n'
            'location = "leading"\nvisibility = "always"\n')
        hold = root / "hold-success"
        calls_path = root / "calls"
        server = fixture(root, held=True)
        window = None
        try:
            window = Window(root, None)
            button = "extension-bar-usage-limits"

            def shown(identifier):
                return window.command(f"find id:{identifier}")["elements"]

            def calls():
                return ([int(pid) for pid in calls_path.read_text().splitlines()]
                        if calls_path.exists() else [])

            def alive(pid):
                try:
                    os.kill(pid, 0)
                except ProcessLookupError:
                    return False
                return True

            def refresh_disabled():
                return any(element["disabled"] for element in shown("usage-limits-refresh"))

            def open_panel():
                window.command(f"click id:{button}")
                until(lambda: shown("usage-limits-panel"))

            def close_panel():
                window.command("key escape")
                until(lambda: not shown("usage-limits-panel"))

            def display(label):
                window.command(f"click id:{button} right")
                window.command('move role:menuitem label:"Display"')
                selector = f'role:menuitem label:"{label}"'
                until(lambda: window.command(f"find {selector}")["elements"])
                window.command(f"click {selector}")

            until(lambda: shown(button))
            until(lambda: len(calls()) == 1)
            open_panel()
            until(refresh_disabled)
            first = calls()[0]
            window.command("wait 650")
            assert calls() == [first], calls()

            close_panel()
            assert alive(first)
            hold.unlink()
            until(lambda: any("5h 75% remaining" in e["label"] for e in shown(button)))
            assert calls() == [first]

            hold.touch()
            (root / "low").touch()
            open_panel()
            until(lambda: len(calls()) == 2)
            until(refresh_disabled)
            second = calls()[1]
            close_panel()
            assert alive(second)
            hold.unlink()
            until(lambda: any("5h 5% remaining" in e["label"] for e in shown(button)))
            assert len(calls()) == 2

            # With just the popup left, closing it cancels and reaps its child.
            display("Icon")
            until(lambda: any(e["label"] == "Usage Limits" for e in shown(button)))
            hold.touch()
            open_panel()
            until(lambda: len(calls()) == 3)
            third = calls()[2]
            close_panel()
            until(lambda: not alive(third), 3)
            assert len(calls()) == 3

            (root / "low").unlink()
            open_panel()
            until(lambda: len(calls()) == 4)
            assert not alive(third)
            hold.unlink()
            until(lambda: any(e["label"] == "5h, 75% left" for e in shown("Primary")))
            assert len(calls()) == 4
            print("Shared Usage Limits inline-first and cancellation smoke passed")
        finally:
            if window:
                window.disconnect()
            if server.poll() is None:
                server.terminate()


def expiry_smoke(display):
    with tempfile.TemporaryDirectory(prefix="tuty-usage-expiry-", dir="/tmp") as directory:
        root = Path(directory)
        (root / "settings.toml").write_text(
            '[extension_bar.preferences.usage-limits]\n'
            f'display = "{display}"\nlocation = "leading"\nvisibility = "always"\n')
        calls = root / "calls"
        server = fixture(root, reset_after=6)
        window = None
        try:
            window = Window(root, None)
            button = "extension-bar-usage-limits"

            def shown(identifier):
                return window.command(f"find id:{identifier}")["elements"]

            def label(identifier, text):
                return any(text in element["label"] for element in shown(identifier))

            if display == "icon":
                assert not calls.exists()
                window.command(f"click id:{button}")
                until(lambda: label("Primary", "5h, 75% left"))
                until(lambda: label("usage-limits-status", "Codex limits expired"), 8)
                assert not shown("Primary")
                assert not any(e["disabled"] for e in shown("usage-limits-refresh"))
                assert len(calls.read_text().splitlines()) == 1
                hold = root / "hold-success"
                hold.touch()
                window.command("click id:usage-limits-refresh")
                until(lambda: label("usage-limits-status", "Loading Codex limits"))
                assert any(e["disabled"] for e in shown("usage-limits-refresh"))
                hold.unlink()
                until(lambda: label("Primary", "5h, 75% left"))
                assert len(calls.read_text().splitlines()) == 2
            else:
                until(lambda: label(button, "5h 75% remaining"))
                until(lambda: label(button, "Codex limits expired"), 8)
                assert not label(button, "75%")
                assert len(calls.read_text().splitlines()) == 1
            print(f"Usage Limits idle expiry passed in {display} mode")
        finally:
            if window:
                window.disconnect()
            server.terminate()


def project_and_zoom_smoke(preference):
    with tempfile.TemporaryDirectory(prefix="tuty-usage-project-", dir="/tmp") as directory:
        root = Path(directory)
        (root / "settings.toml").write_text(
            '[extension_bar.preferences.usage-limits]\n'
            'display = "badge"\nlocation = "leading"\nvisibility = "always"\n')
        project = root / "project"
        config = project / ".tuty" / "config.toml"
        config.parent.mkdir(parents=True)
        config.write_text('[workspace]\nname = "Quota Project Ready"\n' + preference)
        calls = root / "calls"
        server = fixture(root, held=True)
        window = wire = None
        try:
            wire = Wire(root / "control.sock")
            tree = wire.request("layout", {
                "action": "create_workspace", "root": str(project),
            })["value"]["tree"]
            workspace = tree["active"]
            if not preference:
                wire.request("launch", dict(workspace=workspace, placement={"placement": "tab"},
                                            name="Primary", program="/bin/sh", args=[]))
                tree = wire.request("tree", {"revision": None})["value"]["tree"]
                tab = next(w["active_tab"] for w in tree["workspaces"] if w["id"] == workspace)
                wire.request("launch", dict(workspace=workspace,
                                            placement={"placement": "right", "tab": tab},
                                            name="Secondary", program="/bin/sh", args=[]))
            window = Window(root, None)
            button = "extension-bar-usage-limits"

            def shown(identifier):
                return window.command(f"find id:{identifier}")["elements"]

            until(lambda: window.command('find label:"Quota Project Ready"')["elements"])
            if preference:
                if "hidden" in preference:
                    assert not shown(button)
                else:
                    assert any(e["label"] == "Usage Limits" for e in shown(button))
                window.command("wait 300")
                assert not calls.exists(), "Codex started before project preferences were loaded"
                print("Usage Limits respected project startup preferences")
            else:
                until(lambda: calls.exists() and calls.read_text().strip())
                pid = int(calls.read_text().strip())
                until(lambda: shown("split-divider") and shown(button))
                window.command("key cmd-shift-enter")
                until(lambda: not shown(button) and not shown("split-divider"))

                def reaped():
                    try:
                        os.kill(pid, 0)
                    except ProcessLookupError:
                        return True
                    return False

                until(reaped, 3)
                assert len(calls.read_text().splitlines()) == 1
                window.command("key cmd-shift-enter")
                until(lambda: shown(button) and shown("split-divider"))
                until(lambda: len(calls.read_text().splitlines()) == 2)
                (root / "hold-success").unlink()
                until(lambda: any("5h 75% remaining" in e["label"] for e in shown(button)))
                print("Usage Limits stopped in split zoom and resumed on unzoom")
        finally:
            if window:
                window.disconnect()
            if wire:
                wire.close()
            server.terminate()


if __name__ == "__main__":
    main()
    shared_requests_smoke()
    expiry_smoke("icon")
    expiry_smoke("badge")
    project_and_zoom_smoke('[extension_bar]\nhidden = ["usage-limits"]\n')
    project_and_zoom_smoke('[extensions.usage-limits]\ndisplay = "icon"\n')
    project_and_zoom_smoke("")
    retry_smoke()
