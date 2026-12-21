#!/usr/bin/env python3
"""Exercise native Codex mail routing with isolated state and a loopback model endpoint."""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import tempfile
from threading import Thread

from smoke import AppProcess, BIN, Wire, until


class ModelFixture(BaseHTTPRequestHandler):
    def do_POST(self):
        self.rfile.read(int(self.headers.get("Content-Length", 0)))
        self.send_error(400, "Local fixture deliberately does not generate model output")

    def log_message(self, _format, *args):
        pass


def main():
    codex = shutil.which("codex")
    assert codex, "Codex CLI is required for this optional smoke test"
    root = Path(tempfile.mkdtemp(prefix="tuty-codex-mail-", dir="/tmp"))
    root.chmod(0o700)
    print(f"Codex mail artifacts: {root}", flush=True)
    control = root / "control.sock"
    codex_home = root / "codex"
    codex_home.mkdir()
    model = ThreadingHTTPServer(("127.0.0.1", 0), ModelFixture)
    thread = Thread(target=model.serve_forever, daemon=True)
    thread.start()
    (codex_home / "config.toml").write_text(f'''
model = "fixture-codex"
model_provider = "fixture"
approval_policy = "never"
sandbox_mode = "read-only"
[model_providers.fixture]
name = "Isolated model fixture"
base_url = "http://127.0.0.1:{model.server_port}/v1"
wire_api = "responses"
request_max_retries = 0
stream_max_retries = 0
''')
    environment = dict(PATH=os.environ["PATH"], HOME=str(root), CODEX_HOME=str(codex_home), SHELL="/bin/sh")
    server = wire = None
    launches = []
    try:
        with (root / "app.log").open("w") as log:
            server = AppProcess(control, env=environment, stdout=log, stderr=subprocess.STDOUT)
            wire = Wire(control)

            def cli(*args):
                result = subprocess.run([BIN / "tuty", "--socket", control, "--json", *args], env=environment,
                                        capture_output=True, text=True, timeout=6)
                assert result.returncode == 0, (args, result.stderr)
                return json.loads(result.stdout)

            def launch(name):
                project = root / name
                project.mkdir()
                workspace = cli("workspace", "new", str(project))
                reply = wire.request("launch", {"workspace": workspace, "placement": {"placement": "tab"},
                                               "name": name, "program": str(BIN / "tuty"),
                                               "args": ["agent", "codex", "--codex", codex]})["value"]
                launches.append(reply["session"])
                return reply["session"]["id"]

            def text(id):
                return cli("session", "text", id, "--all")

            a, b = launch("Codex A"), launch("Codex B")
            until(lambda: all("OpenAI Codex" in text(id) for id in (a, b)), timeout=20)
            for sender, recipient, body in [(a, b, "First letter AG42-B"), (b, a, "First letter AG42-A")]:
                sent = cli("msg", "send", "--as", sender, "--to", recipient, body)
                assert sent["queued"] == [recipient]
                until(lambda: body in text(recipient), timeout=12)
                until(lambda: not cli("msg", "read", "--as", recipient)["messages"])
                assert body not in text(sender)
            print(json.dumps({"passed": True, "artifacts": str(root), "sessions": [a, b]}, indent=2))
    finally:
        try:
            if wire is not None and launches:
                pids = {session["id"]: session["pid"] for session in launches}

                def running():
                    return [session["pid"] for session in wire.request("list")["value"]
                            if pids.get(session["id"]) == session["pid"] and session["status"]["state"] == "running"]

                for pid in running():
                    try:
                        os.kill(pid, signal.SIGTERM)
                    except ProcessLookupError:
                        pass
                until(lambda: not running(), timeout=8)
        finally:
            if wire is not None:
                wire.close()
            if server is not None:
                server.terminate()
                server.wait(timeout=8)
            model.shutdown()
            model.server_close()
            thread.join(timeout=3)


if __name__ == "__main__":
    main()
