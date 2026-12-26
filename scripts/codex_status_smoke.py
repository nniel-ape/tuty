#!/usr/bin/env python3
"""Exercise real Codex TUIs with an isolated shared daemon and loopback model."""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import shutil
import shlex
import signal
import uuid
import subprocess
import tempfile
import threading
from smoke import AppProcess, BIN, Wire, until


class Model(BaseHTTPRequestHandler):
    def do_POST(self):
        raw = self.rfile.read(int(self.headers["content-length"]))
        self.server.release.wait(10)
        events = [
            ("response.created", dict(response=dict(id="resp_1"))),
            ("response.output_item.done", dict(item=dict(type="message", role="assistant", id="msg_1",
                                                        content=[dict(type="output_text", text="Done")]))),
            ("response.completed", dict(response=dict(id="resp_1"))),
        ]
        if b"permission-probe" in raw and any(t.get("name") == "exec_command" for t in json.loads(raw).get("tools", [])):
            args = dict(cmd="printf test", sandbox_permissions="require_escalated",
                        justification="Local fixture. Reject this test request.")
            events[1] = ("response.output_item.done", dict(item=dict(
                type="function_call", call_id="test", name="exec_command", arguments=json.dumps(args))))
        payload = "".join(f"event: {event}\ndata: {json.dumps(dict(type=event, **data))}\n\n"
                          for event, data in events).encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def log_message(self, *args):
        pass


def run(home, model):
    codex = shutil.which("codex")
    assert codex
    ch = home / ".codex"
    ch.mkdir()
    env = dict(GIT_ALLOW_PROTOCOL="file", HOME=str(home), CODEX_HOME=str(ch), PATH=os.environ['PATH'], SHELL='/bin/zsh', LANG='en_US.UTF-8')
    (ch / 'config.toml').write_text(f'''model = "gpt-5.4"
model_provider = "fixture"
approval_policy = "on-request"
sandbox_mode = "workspace-write"
check_for_update_on_startup = false
[projects."{home}"]
trust_level = "trusted"
[features]
enable_request_compression = false
plugins = false
[model_providers.fixture]
name = "Isolated model fixture"
base_url = "http://127.0.0.1:{model.server_port}/v1"
wire_api = "responses"
request_max_retries = 0
stream_max_retries = 0
''')
    control = home / "control.sock"

    def daemon(action):
        subprocess.run([codex, "app-server", "daemon", action], env=env, cwd=home, check=True, timeout=20)

    def launch(*args):
        return wire.request("create", dict(cwd=str(home), program=codex, args=args,
                            size=dict(columns=120, rows=36, cell_width=8, cell_height=16)))["value"]["id"]

    def state(sid):
        return wire.request("tree", {"revision": None})["value"]["activity"].get(sid, {}).get("agent", {}).get("state")

    def cli(*args, **kwargs):
        return subprocess.run([BIN / "tuty", "--socket", control, "session", *args],
                              capture_output=True, text=True, timeout=5, **kwargs)

    def current(thread):
        return cli("current", env=dict(env, CODEX_THREAD_ID=thread, TUTY_SESSION_ID=second))

    server = wire = None
    try:
        daemon("start")
        server = AppProcess(control, env=env)
        wire = Wire(control)
        shell = wire.request("create", dict(cwd=str(home), program="/bin/zsh", args=["-f"],
                                     size=dict(columns=120, rows=36, cell_width=8, cell_height=16)))["value"]
        first = shell["id"]
        cli("type", shlex.quote(codex), "--id", first, "--enter", check=True)
        second = launch()
        until(lambda: state(first) == state(second) == "idle", timeout=15)
        def submit(text):
            cli("type", text, "--paste", "--id", first, check=True)
            until(lambda: text in cli("text", first).stdout)
            cli("type", "", "--id", first, "--enter", check=True)

        def restart():
            nonlocal wire, server
            wire.close()
            server.kill()
            server.wait(timeout=8)
            server = AppProcess(control, env=env)
            wire = Wire(control)

        submit("hello")
        until(lambda: state(first) == "working")
        assert state(second) == "idle"
        assert "not available" in current(str(uuid.uuid4())).stderr
        restart()
        until(lambda: state(first) == "working")
        model.release.set()
        until(lambda: state(first) == "completed")
        thread = until(lambda: next((p.stem[-36:] for p in ch.rglob("rollout-*.jsonl")), None))
        until(lambda: current(thread).stdout.strip() == first)
        restart()
        until(lambda: state(first) == "completed")
        assert current(thread).stdout.strip() == first
        done = wire.request("tree", {"revision": None})["value"]["activity"][first]["agent"]
        wire.request("activity", dict(id=first, update=dict(kind="agent_status",
                     expected=done, agent=dict(done, state="idle"))))
        until(lambda: state(first) == "idle")
        restart()
        until(lambda: state(first) == "idle")
        submit("again")
        until(lambda: state(first) == "completed")
        other = launch("resume", thread)
        until(lambda: state(other) == "idle")
        until(lambda: "multiple terminals" in current(thread).stderr)
        submit("/new")
        until(lambda: current(thread).stdout.strip() == other)
        submit("/resume " + thread)
        until(lambda: "multiple terminals" in current(thread).stderr)
        cli("terminate", other, check=True)
        until(lambda: current(thread).stdout.strip() == first)
        # Only the fixture TUI dies. Its parent shell remains in the same PTY.
        pids = subprocess.check_output(["pgrep", "-P", str(shell["pid"]), "-x", "codex"], text=True).split()
        assert len(pids) == 1
        os.kill(int(pids[0]), signal.SIGKILL)
        until(lambda: current(thread).returncode != 0)
        embedded = launch("--no-daemon")
        until(lambda: state(embedded) == "idle", timeout=15)
        cli("type", "permission-probe", "--paste", "--id", second, check=True)
        until(lambda: "permission-probe" in cli("text", second).stdout)
        cli("type", "", "--id", second, "--enter", check=True)
        until(lambda: state(second) == "waiting")
        restart()
        until(lambda: state(second) == "waiting" and state(embedded) == "idle")
        assert state(embedded) == "idle"
        cli("type", "\x1b", "--id", second, check=True)
        until(lambda: state(second) == "idle")
        print("Codex native statuses, shared daemon, duplicate resume and /new passed")
    except Exception:
        if wire and "first" in locals():
            print(cli("text", first).stdout[-600:])
            if "thread" in locals():
                print(current(thread))
        raise
    finally:
        model.release.set()
        if wire:
            wire.close()
        try:
            if server:
                server.terminate()
        finally:
            daemon("stop")


if __name__ == "__main__":
    with ThreadingHTTPServer(("127.0.0.1", 0), Model) as model, tempfile.TemporaryDirectory(dir="/tmp") as tmp:
        model.release = threading.Event()
        threading.Thread(target=model.serve_forever, daemon=True).start()
        try:
            run(Path(tmp).resolve(), model)
        finally:
            model.shutdown()
