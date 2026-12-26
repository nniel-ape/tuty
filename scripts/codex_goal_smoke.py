#!/usr/bin/env python3
"""Exercise the managed Codex TUI, mailbox and private status adapter with a loopback model."""
from http.server import ThreadingHTTPServer
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import threading

from websockets.sync.client import unix_connect
from codex_status_smoke import Model
from smoke import AppProcess, BIN, Window, Wire, until


class MailModel(Model):
    def respond(self, raw):
        # Hold one request beyond the RPC deadline, then capture the very
        # next model input before allowing the same turn to finish.
        if b"fixture second turn" in raw and not self.server.steered.is_set():
            if not self.server.started.is_set():
                self.server.started.set()
                assert self.server.advance.wait(self.server.hold_seconds + 15)
                plan = [dict(step="Wait for mail", status="in_progress")]
                return dict(type="function_call", call_id="step",
                            name="update_plan", arguments=json.dumps(dict(plan=plan)))
            self.server.context = json.loads(raw)["input"]
            self.server.steered.set()
        return super().respond(raw)


def run(root, model, artifacts):
    codex = shutil.which("codex")
    assert codex
    home = root / ".codex"
    home.mkdir()
    (home / "config.toml").write_text(f'''model = "gpt-5.4"
model_provider = "fixture"
approval_policy = "on-request"
sandbox_mode = "workspace-write"
check_for_update_on_startup = false
[projects."{root}"]
trust_level = "trusted"
[features]
goals = true
plugins = false
enable_request_compression = false
[model_providers.fixture]
name = "Isolated model fixture"
base_url = "http://127.0.0.1:{model.server_port}/v1"
wire_api = "responses"
request_max_retries = 0
stream_max_retries = 0
stream_idle_timeout_ms = 370000
''')
    env = dict(PATH=os.environ["PATH"], HOME=str(root), CODEX_HOME=str(home),
               SHELL="/bin/zsh", LANG="en_US.UTF-8", GIT_ALLOW_PROTOCOL="file")
    # Capture only the address of this fixture's private server.
    wrapper = root / "codex-fixture"
    wrapper.write_text(f'''#!/usr/bin/env python3
import os, sys
from pathlib import Path
if "--listen" in sys.argv and "app-server" in sys.argv:
    Path({str(root / 'address')!r}).write_text(sys.argv[sys.argv.index("--listen")+1].removeprefix("unix://"))
os.execv({codex!r}, [{codex!r}, *sys.argv[1:]])
''')
    wrapper.chmod(0o700)
    control = root / "control.sock"
    app = AppProcess(control, env=env)
    wire = window = None
    try:
        wire = Wire(control)
        project = wire.request("layout", dict(action="create_workspace", root=str(root)))["value"]["tree"]["active"]
        launch = wire.request("launch", dict(workspace=project, name="Goal fixture",
                              placement=dict(placement="tab"), program=str(BIN / "tuty"),
                              args=["agent", "codex", "--codex", str(wrapper)]))["value"]
        sid = launch["session"]["id"]
        surface = launch["surface"]

        def agent():
            return wire.request("tree", {"revision": None})["value"]["activity"].get(sid, {}).get("agent") or {}

        def expect(state):
            def check():
                status = agent()
                return status.get("state") == state and status["revision"]

            try:
                revision = until(check, timeout=15)
                print(state, revision, flush=True)
                return revision
            except AssertionError:
                raise AssertionError(f"expected {state}, got {agent().get('state')}") from None

        def mail(body):
            return json.loads(subprocess.check_output(
                [BIN / "tuty", "--socket", control, "--json", "msg", "send", "--to", sid, body],
                env=env, timeout=6))["id"]

        def inbox():
            return json.loads(subprocess.check_output(
                [BIN / "tuty", "--socket", control, "--json", "msg", "read", "--as", sid],
                env=env, timeout=6))["messages"]

        # Queue before waiting for the TUI to initialize. The mailbox listener
        # must deliver this prompt even while the status observer starts up.
        mail("fixture first turn")
        first = expect("working")
        with unix_connect((root / "address").read_text()) as ws:
            def call(method, **params):
                ws.send(json.dumps(dict(id=1, method=method, params=params)))
                while True:
                    reply = json.loads(ws.recv(timeout=5))
                    if reply.get("id") == 1 and "method" not in reply:
                        assert "result" in reply, method
                        return reply["result"]

            call("initialize", clientInfo=dict(name="fixture", version="1"), capabilities=dict(experimentalApi=True))
            ws.send('{"method":"initialized"}')
            thread, = until(lambda: call("thread/loaded/list")["data"])
            model.release.set()
            done = expect("completed")
            model.release.clear()
            call("thread/goal/set", threadId=thread, objective="fixture", status="active")
            quiet = expect("goal_active")
            window = Window(root, None)
            command = window.command

            def sidebar(label):
                return any(label in row["label"] for row in command(f"find id:agent-{surface}")["elements"])

            def capture(name):
                if artifacts:
                    command("screenshot " + str(artifacts / (name + ".png")))

            until(lambda: sidebar("Goal active"))
            command(f"move id:agent-{surface}")
            command("wait 800")
            capture("goal-sidebar")
            command("key cmd-alt-0")
            until(lambda: command("find id:dashboard-agents")["elements"])
            command("click id:dashboard-agents")
            until(lambda: command('find id:"dashboard-filter-Goal active"')["elements"])
            command('click id:"dashboard-filter-Goal active"')
            until(lambda: command(f"find id:dashboard-pane-{surface}")["elements"])
            capture("goal-dashboard")
            command("key escape")
            until(lambda: not command("find id:workspace-dashboard")["elements"])
            mail("fixture second turn")
            second = expect("working")
            until(lambda: sidebar("Working"))
            capture("working")
            assert first < done < quiet < second
            assert model.started.wait(5)

            def current():
                return call("thread/turns/list", threadId=thread, limit=1, itemsView="notLoaded")["data"][0]

            active = current()["id"]
            reports = [mail(f"fixture active mail {name}") for name in ("A", "B")]
            assert not model.steered.wait(model.hold_seconds)
            assert [letter["id"] for letter in inbox()] == reports
            assert not call("thread/queue/list", threadId=thread)["data"]
            model.advance.set()
            assert model.steered.wait(8), "missing next model request"
            turn = current()
            assert turn["id"] == active and turn["status"] == "inProgress"
            received = [x for x in model.context if x.get("role") == "user" and "fixture active mail" in str(x)]
            assert len(received) == 2 and all(letter in str(item) for letter, item in zip(reports, received))
            until(lambda: not inbox())
            assert not call("thread/queue/list", threadId=thread)["data"]
            print(f"Both reports arrived in order before completion after {model.hold_seconds}s hold",
                  active, reports, flush=True)

            # An earlier submission may remain queued after the thread
            # becomes steerable again. Later mail must stay behind it.
            earlier = call("thread/queue/add", threadId=thread, clientUserMessageId="earlier",
                           input=[dict(type="text", text="fixture queued first")])["queuedSubmission"]
            later = mail("fixture queued second")
            until(lambda: not inbox())
            queue = call("thread/queue/list", threadId=thread)["data"]
            assert [item["clientUserMessageId"] for item in queue] == [earlier["clientUserMessageId"], later]
            assert current()["id"] == active
            for item in queue:
                assert call("thread/queue/delete", threadId=thread, queuedSubmissionId=item["id"])["deleted"]
            print("Later mail stayed behind the queued letter on the same active turn", flush=True)
            call("thread/goal/clear", threadId=thread)
            model.release.set()
            finished = expect("completed")
            model.release.clear()
            call("thread/goal/set", threadId=thread, objective="fixture approval", status="active")
            quiet_again = expect("goal_active")
            # Keep the turn ID to cancel this approval without injecting keys.
            turn = call("turn/start", threadId=thread, input=[dict(type="text", text="permission-probe")])
            third = expect("working")
            model.release.set()
            waiting = expect("waiting")
            until(lambda: sidebar("Waiting for input"))
            capture("waiting")
            assert agent()["reason"] == "permission"
            assert second < finished < quiet_again < third < waiting
            blocked = mail("fixture blocked mail")
            until(lambda: not inbox())
            queued, = call("thread/queue/list", threadId=thread)["data"]
            assert queued["clientUserMessageId"] == blocked
            assert call("thread/queue/delete", threadId=thread, queuedSubmissionId=queued["id"])["deleted"]
            call("thread/goal/clear", threadId=thread)
            assert call("thread/loaded/list")["data"] == [thread]
            assert expect("waiting") == waiting
            call("turn/interrupt", threadId=thread, turnId=turn["turn"]["id"])
            assert expect("idle") > waiting
            assert call("thread/loaded/list")["data"] == [thread]
            assert not inbox()
            print("Managed Codex queued mail, completion, goal active, working, approval and liveness passed")
    finally:
        model.release.set()
        model.advance.set()
        if window:
            window.disconnect()
        if wire:
            wire.close()
        app.terminate()


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--artifacts", type=Path, help="Existing private directory for fixture screenshots")
    parser.add_argument("--long-turn", action="store_true", help="Hold the model past five minutes")
    args = parser.parse_args()
    with ThreadingHTTPServer(("127.0.0.1", 0), MailModel) as model, tempfile.TemporaryDirectory(dir="/tmp") as tmp:
        model.release = threading.Event()
        model.hold_seconds = 305 if args.long_turn else 11
        model.started = threading.Event()
        model.advance = threading.Event()
        model.steered = threading.Event()
        threading.Thread(target=model.serve_forever, daemon=True).start()
        try:
            run(Path(tmp).resolve(), model, args.artifacts)
        finally:
            model.shutdown()
