"""Measure public IPC in ms with 50 active PTYs and five retained viewports.

Run after a workspace build. Use --bin target/release for optimized timings.
Two runtime workers expose starvation from concurrent reads and writes to a paused helper.
Quick Terminal timing includes CLI startup, Tree, input delivery and shell execution.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack, closing
import json
import os
from pathlib import Path
import signal
import subprocess
import tempfile
import time
import uuid

import smoke


def timed(call):
    start = time.monotonic()
    value = call()
    return round(1000 * (time.monotonic() - start), 3), value


def run(root, stack, check):
    path = root / "control.sock"
    wrapper = root / "helper"
    wrapper.write_text("""#!/bin/sh
echo $$ > "$2.pid"
if [ -f "$HOME/delay" ]; then
    echo "$2" > "$HOME/starting"
    sleep 0.4
fi
exec "$HELPER" "$@"
""")
    wrapper.chmod(0o700)
    env = dict(HOME=str(root), PATH="/usr/bin:/bin", SHELL="/bin/sh",
               TUTY_SESSION_BIN=str(wrapper), HELPER=str(smoke.BIN / "tuty-session"),
               TOKIO_WORKER_THREADS="2")
    app = smoke.AppProcess(path, env=env)
    stack.callback(app.terminate)

    def connect():
        return stack.enter_context(closing(smoke.Wire(path)))

    control, foreground, slow, sender, reader = [connect() for _ in range(5)]
    pool = stack.enter_context(ThreadPoolExecutor(5))
    workspace = control.request("layout", dict(action="create_workspace", root=str(root)))["value"]["tree"]["active"]

    def launch(program="/bin/sh", args=None):
        return control.request("launch", dict(workspace=workspace, placement={"placement": "tab"},
                                              program=program, args=args or []))["value"]

    paused = launch()
    sid = paused["session"]["id"]
    slow.request("attach", dict(id=sid))
    fg = launch()["session"]["id"]
    foreground.request("attach", dict(id=fg))
    control.request("open_auxiliary", dict(key={"scope": "quick"}, cwd=str(root)))
    for _ in range(27):
        launch()
    exited = [launch("/bin/sh", ["-c", "printf done"])["session"]["id"] for _ in range(5)]
    writer = ("import time\nwhile True:\n print(('x'*78+'\\n')*16,flush=True)\n time.sleep(.025)")
    for _ in range(20):
        launch("/usr/bin/python3", ["-c", writer])

    def tree():
        return reader.request("tree", {"revision": None})["value"]["tree"]

    live = control.request("list")["value"]
    assert sum(item["status"]["state"] == "running" for item in live) == 50
    assert all(item["status"]["state"] == "exited" for item in live if item["id"] in exited)
    tab = tree()["workspaces"][0]["tabs"][0]["id"]
    target = dict(workspace=workspace, tab=tab, pane=None, bindings=[[paused["surface"], sid]])

    def quick_type():
        marker = root / "typed"
        marker.unlink(missing_ok=True)
        subprocess.run([smoke.BIN / "tuty", "--socket", path, "quick", "type", "--stdin"],
                       env=env, input=b": > typed\n", timeout=5, check=True)
        smoke.until(marker.exists)

    result = {"quick_type_idle": timed(quick_type)[0]}

    def probe(future, tabs):
        time.sleep(.06)
        assert not future.done()
        reading = pool.submit(timed, tree)
        typing = pool.submit(timed, quick_type)
        ack = timed(lambda: foreground.request("input", dict(id=fg, input={"Text": "x"})))[0]
        delay, snapshot = reading.result()
        quick = typing.result()[0]
        if check:
            assert len(snapshot["workspaces"][0]["tabs"]) == tabs
            assert max(quick, ack) < 200, (quick, ack)
        return dict(tree=delay, input=ack, quick_type=quick)

    (root / "delay").touch()
    starting = pool.submit(launch)
    # Exercise callbacks from a child while its identity is still private to the helper.
    marker = root / "starting"
    record = smoke.until(lambda: marker.read_text().strip() if marker.exists() else None)
    pending = str(uuid.UUID(Path(record).stem))
    caller = dict(env, TUTY_SOCKET=str(path), TUTY_SESSION_ID=pending)

    def cli(*args):
        return json.loads(subprocess.check_output([smoke.BIN / "tuty", "--json", *args],
                                                  env=caller, timeout=5))

    current = pool.submit(cli, "session", "current")
    message = pool.submit(cli, "msg", "send", "--to", fg, "starting")
    result["launch"] = probe(starting, 54)
    launched = starting.result()
    assert current.result()["surface_id"] == launched["surface"]
    assert message.result()["queued"] == [fg]

    pid = int((root / "sessions" / (sid.replace("-", "") + ".json.pid")).read_text())
    parent = subprocess.check_output(["/bin/ps", "-o", "ppid=", "-p", str(paused["session"]["pid"])])
    assert pid > 1 and pid == int(parent)
    os.kill(pid, signal.SIGSTOP)
    try:
        closing_tab = pool.submit(control.request, "close_terminals", dict(target=target, confirmed=False))
        result["close"] = probe(closing_tab, 55)
        assert closing_tab.result()["result"] == "confirm_close"
    finally:
        os.kill(pid, signal.SIGCONT)

    def resume_helper():
        time.sleep(.35)
        os.kill(pid, signal.SIGCONT)

    for label, read, write in (
        ("screen_input", ("screen", dict(id=sid, revision=None, scroll_offset=0)),
         ("session_input", dict(id=sid, input={"Text": "x"}))),
        ("text_paste", ("session_text", dict(id=sid, scroll_offset=0)),
         ("paste_text", dict(id=sid, text="x"))),
    ):
        os.kill(pid, signal.SIGSTOP)
        try:
            reading = pool.submit(slow.request, *read)
            sending = pool.submit(sender.request, *write)
            resume = pool.submit(resume_helper)
            result[label] = probe(reading, 55)
            resume.result()
        finally:
            os.kill(pid, signal.SIGCONT)
        reading.result()
        try:
            sending.result()
        except AssertionError as error:
            if "session_unavailable" not in str(error):
                raise
    os.kill(pid, signal.SIGSTOP)
    try:
        discarding = pool.submit(control.request, "close_terminals", dict(target=target, confirmed=True))
        result["discard"] = probe(discarding, 54)
        discarding.result()
    finally:
        os.kill(pid, signal.SIGCONT)
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="Require responsive reads and atomic publication")
    parser.add_argument("--bin", type=Path, default=smoke.BIN)
    options = parser.parse_args()
    smoke.BIN = options.bin.resolve()
    with tempfile.TemporaryDirectory(dir="/tmp") as directory, ExitStack() as stack:
        run(Path(directory), stack, options.check)
