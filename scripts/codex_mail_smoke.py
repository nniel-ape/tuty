#!/usr/bin/env python3
"""Exercise native Codex mail routing with isolated state and a loopback model endpoint."""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import shlex
import shutil
import signal
import subprocess
import tempfile
from threading import Thread

from smoke import AppProcess, BIN, Window, Wire, until


class ModelFixture(BaseHTTPRequestHandler):
    def do_POST(self):
        raw = self.rfile.read(int(self.headers.get("Content-Length", 0)))
        request = json.loads(raw)
        self.server.requests.append(request)
        if b"Pair first letter AG42" not in raw or b"tuty-pair-fixture" in raw:
            self.send_error(400, "Local fixture deliberately does not generate model output")
            return
        tool = next((tool for tool in request.get("tools", []) if tool.get("name") == "mcp__tuty_mail__send"), None)
        namespace = next((tool for tool in request.get("tools", []) if tool.get("name") == "mcp__tuty_mail"), None)
        assert tool is not None or namespace is not None, [(t.get("name"), t.get("type")) for t in request.get("tools", [])]
        item = {"type": "function_call", "call_id": "tuty-pair-fixture",
                "arguments": json.dumps({"text": "Native Astra reply AG42"})}
        if tool is not None:
            item["name"] = tool["name"]
        else:
            item.update(name="send", namespace=namespace["name"])
        events = [{"type": "response.created", "response": {"id": "fixture-pair"}},
                  {"type": "response.output_item.done", "item": item},
                  {"type": "response.completed", "response": {"id": "fixture-pair"}}]
        payload = "".join(f"event: {event['type']}\ndata: {json.dumps(event)}\n\n" for event in events).encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def log_message(self, _format, *args):
        pass


def main():
    codex = shutil.which("codex")
    assert codex, "Codex CLI is required for this smoke test"
    root = Path(tempfile.mkdtemp(prefix="tuty-codex-mail-", dir="/tmp"))
    root.chmod(0o700)
    print(f"Codex mail artifacts: {root}", flush=True)
    control = root / "control.sock"
    traced_codex = root / "trace-codex"
    traced_codex.write_text(f'''#!/usr/bin/env python3
import json, os, sys
from pathlib import Path
if "app-server" in sys.argv and "--listen" in sys.argv:
    endpoint = sys.argv[sys.argv.index("--listen") + 1].removeprefix("unix://")
    record = Path({str(root)!r}) / ("server-" + os.environ["TUTY_SESSION_ID"] + ".json")
    staging = record.with_suffix(".tmp")
    staging.write_text(json.dumps({{"pid": os.getpid(), "endpoint": endpoint}}))
    staging.replace(record)
os.execv({codex!r}, [{codex!r}, *sys.argv[1:]])
''')
    traced_codex.chmod(0o700)
    config = root / "tuty.toml"
    config.write_text('[[commands]]\nid = "user.codex-pair"\ntitle = "Codex + Codex"\n'
                      f'program = {json.dumps(str(Path(__file__).resolve().with_name("tuty-codex-pair")))}\n'
                      'args = []\n')
    config.chmod(0o600)
    codex_home = root / "codex"
    codex_home.mkdir()
    model = ThreadingHTTPServer(("127.0.0.1", 0), ModelFixture)
    model.requests = []
    thread = Thread(target=model.serve_forever, daemon=True)
    thread.start()
    (codex_home / "config.toml").write_text(f'''
model = "gpt-5.4"
model_provider = "fixture"
approval_policy = "never"
sandbox_mode = "workspace-write"
check_for_update_on_startup = false
[features]
plugins = false
enable_request_compression = false
[model_providers.fixture]
name = "Isolated model fixture"
base_url = "http://127.0.0.1:{model.server_port}/v1"
wire_api = "responses"
request_max_retries = 0
stream_max_retries = 0
''')
    environment = dict(GIT_ALLOW_PROTOCOL="file", REVIEW_MODEL="gpt-5.4", TUTY_BIN=str(BIN / "tuty"), CODEX_BIN=str(traced_codex), PATH=os.environ["PATH"], HOME=str(root), CODEX_HOME=str(codex_home), SHELL="/bin/sh")
    server = wire = None
    launches = []

    def app_server(id):
        record = root / f"server-{id}.json"
        return until(lambda: json.loads(record.read_text()) if record.exists() else None)

    def server_alive(info):
        result = subprocess.run(["/bin/ps", "-p", str(info["pid"]), "-o", "command="],
                                capture_output=True, text=True, timeout=3)
        return f'unix://{info["endpoint"]}' in result.stdout
    try:
        with (root / "app.log").open("w") as log:
            server = AppProcess(control, env=environment, config=config, stdout=log, stderr=subprocess.STDOUT)
            wire = Wire(control)

            def cli(*args):
                result = subprocess.run([BIN / "tuty", "--socket", control, "--json", *args], env=environment,
                                        capture_output=True, text=True, timeout=6)
                assert result.returncode == 0, (args, result.stderr)
                return json.loads(result.stdout) if result.stdout else None

            def launch(name, interactive_shell=False, pair=False):
                project = root / name
                project.mkdir()
                workspace = cli("workspace", "new", str(project))
                arguments = ["agent", "codex", "--codex", str(traced_codex)]
                program, args = ("/bin/zsh", ["-f"]) if interactive_shell else (str(BIN / "tuty"), arguments)
                if pair:
                    cli("workspace", "select", workspace)
                    window = Window(root, None)
                    try:
                        until(lambda: window.command("find id:sidebar-actions")["elements"])
                        window.command("key cmd-shift-p")
                        until(lambda: window.command("find role:textinput within=command-palette")["elements"])
                        window.command("type Codex + Codex")
                        window.command("key enter")
                        def paired_tab():
                            layout = cli("tree")
                            for item in layout["tree"]["workspaces"]:
                                if item["id"] == workspace:
                                    for tab in item["tabs"]:
                                        if tab["right"]:
                                            return next(s["session"] for s in layout["surfaces"]
                                                        if s["id"] == tab["left"])
                        return until(paired_tab, timeout=15)
                    finally:
                        window.disconnect()
                else:
                    reply = wire.request("launch", {"workspace": workspace, "placement": {"placement": "tab"},
                                                   "name": name, "program": program, "args": args})["value"]
                if not interactive_shell:
                    launches.append(reply["session"])
                id = reply["session"]["id"]
                if interactive_shell:
                    cli("session", "type", shlex.join([str(BIN / "tuty"), *arguments]), "--id", id, "--enter")
                return id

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
            shell = launch("Codex in zsh", interactive_shell=True)
            until(lambda: "OpenAI Codex" in text(shell), timeout=20)
            cli("msg", "send", "--as", b, "--to", shell, "Shell mailbox is ready")
            until(lambda: "Shell mailbox is ready" in text(shell), timeout=12)
            until(lambda: not cli("msg", "read", "--as", shell)["messages"])
            failures = []
            for name, id in [("direct agent", a), ("agent in zsh", shell)]:
                info = app_server(id)
                endpoint = Path(info["endpoint"])
                assert endpoint.is_socket() and server_alive(info), info
                report = cli("session", "close", "--target", id, "--force")
                assert report["closed"] == [id], report
                try:
                    until(lambda: not server_alive(info) and not endpoint.parent.exists(), timeout=6)
                except AssertionError:
                    failures.append((name, server_alive(info), endpoint.parent.exists(), info))
            assert not failures, failures

            sol = launch("Codex Pair", pair=True)

            def started_pair():
                layout = cli("tree")
                surfaces = {surface["id"]: surface["session"] for surface in layout["surfaces"]}
                for workspace in layout["tree"]["workspaces"]:
                    for tab in workspace["tabs"]:
                        if surfaces.get(tab["left"]) == sol and tab["right"]:
                            assert tab["focus"] == tab["left"], tab
                            return surfaces.get(tab["right"])
                return None

            astra = until(started_pair, timeout=15)
            before_pair = cli("tree")["tree"]
            for id, reason in [(sol, "already has two panes"), (astra, "requires the primary terminal")]:
                try:
                    wire.request("launch_peer", {"session": id, "cwd": str(root), "program": "/bin/false", "args": []})
                except AssertionError as error:
                    assert reason in str(error), error
                else:
                    raise AssertionError("overlapping peer launch was accepted")
            assert cli("tree")["tree"] == before_pair
            until(lambda: all("OpenAI Codex" in text(id) for id in (sol, astra)), timeout=20)
            assert not any("You are Astra" in json.dumps(r) or "You are Sol" in json.dumps(r) for r in model.requests)
            sent = cli("msg", "send", "--as", sol, "--peer", "Pair first letter AG42")
            assert sent["queued"] == [astra]
            until(lambda: "Native Astra reply AG42" in text(sol), timeout=12)
            assert "Pair first letter AG42" in text(astra)
            # Inspect the request Codex actually sent, including role instructions and reasoning effort.
            astra_requests = [request for request in model.requests if "Pair first letter AG42" in json.dumps(request)]
            assert astra_requests and "You are Astra" in json.dumps(astra_requests[0]), "Astra role was missing"
            assert astra_requests[0].get("reasoning", {}).get("effort") == "high", astra_requests[0].get("reasoning")
            assert astra_requests[0]["model"] == "gpt-5.4"
            def thread_policy(marker, role):
                for rollout in (codex_home / "sessions").rglob("*.jsonl"):
                    records = [json.loads(line) for line in rollout.read_text().rpartition("\n")[0].splitlines()]
                    if not any(record["type"] == "response_item" and record["payload"].get("role") == "user"
                               and marker in json.dumps(record["payload"]) for record in records):
                        continue
                    assert "Tuty mail" not in json.dumps([r for r in records if r["payload"].get("role") == "user"])
                    assert any(record["type"] == "response_item" and record["payload"].get("role") == "developer"
                               and f"You are {role}" in json.dumps(record["payload"]) for record in records), role
                    for record in records:
                        if record["type"] == "turn_context":
                            return record["payload"]["sandbox_policy"]["type"]

            assert thread_policy("Pair first letter AG42", "Astra") == "read-only"
            assert thread_policy("Native Astra reply AG42", "Sol") == "workspace-write"
            def pair_pids():
                return {s["id"]: s["pid"] for s in wire.request("list")["value"]
                        if s["id"] in (sol, astra) and s["status"]["state"] == "running"}

            pids = pair_pids()
            assert len(pids) == 2, pids
            agents = [app_server(id) for id in (sol, astra)]
            wire.close()
            wire = None
            # AppProcess.terminate also ends the fixture's sessions.
            subprocess.Popen.terminate(server)
            server.wait(timeout=8)
            server = AppProcess(control, env=environment, config=config, stdout=log, stderr=subprocess.STDOUT)
            wire = Wire(control)
            assert pair_pids() == pids and all(map(server_alive, agents))
            for sender, recipient in [(sol, astra), (astra, sol)]:
                body = f"After restart {recipient[:8]}"
                assert cli("msg", "send", "--as", sender, "--peer", body)["queued"] == [recipient]
                until(lambda: body in text(recipient), timeout=12)
                screen = text(recipient)
                assert "Broken pipe" not in screen and "Tuty mailbox listener exited" not in screen
            cli("session", "close", "--force", "--target", sol)
            print(json.dumps({"passed": True, "artifacts": str(root), "sessions": [a, b],
                              "pair": {"sol": sol, "astra": astra}}, indent=2))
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
            for record in root.glob("server-*.json"):
                info = json.loads(record.read_text())
                if server_alive(info):
                    os.kill(info["pid"], signal.SIGTERM)
                    until(lambda: not server_alive(info))
                endpoint = Path(info["endpoint"])
                endpoint.unlink(missing_ok=True)
                if endpoint.parent.is_dir():
                    endpoint.parent.rmdir()
            model.shutdown()
            model.server_close()
            thread.join(timeout=3)


if __name__ == "__main__":
    main()
