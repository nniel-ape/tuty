#!/usr/bin/env python3
"""Exercise the Usage Limits popover with a fake Codex app server."""
import os
from pathlib import Path
from subprocess import TimeoutExpired
import sys
import tempfile
import tomllib

from smoke import AppProcess, Window, until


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
        codex = root / "codex"
        codex.write_text(f"#!{sys.executable}\n" + """
import json
import os
import sys
import time

assert sys.argv[1:] == ["app-server", "--listen", "stdio://"]
for line in sys.stdin:
    message = json.loads(line)
    match message["method"]:
        case "initialize":
            with open(os.environ["TUTY_TEST_CODEX_CALLS"], "a") as calls:
                calls.write("read\\n")
            result = {}
        case "initialized":
            continue
        case "account/read":
            result = {"account": None if os.path.exists(os.environ["TUTY_TEST_CODEX_SIGNED_OUT"])
                      else {"type": "chatgpt"}}
        case "account/rateLimits/read":
            result = {"rateLimits": {"primary": {
                "usedPercent": 95 if os.path.exists(os.environ["TUTY_TEST_LOW"]) else 25, "windowDurationMins": 300,
                "resetsAt": int(time.time()) + 3600,
            }}}
        case method:
            raise AssertionError(method)
    print(json.dumps({"id": message["id"], "result": result}), flush=True)
""")
        codex.chmod(0o700)
        server = AppProcess(root / "control.sock", env=dict(
            os.environ, PATH=f"{root}{os.pathsep}{os.environ['PATH']}",
            TUTY_TEST_LOW=str(low),
            TUTY_TEST_CODEX_CALLS=str(calls),
            TUTY_TEST_CODEX_SIGNED_OUT=str(signed_out),
        ))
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


if __name__ == "__main__":
    main()
