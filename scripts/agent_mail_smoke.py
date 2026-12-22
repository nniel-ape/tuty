#!/usr/bin/env python3
"""Exercise Pi -> Claude Code and Pi -> OpenCode using local model fixtures."""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import shutil
import shlex
import subprocess
import tempfile
from threading import Event, Thread

from smoke import AppProcess, BIN, Wire, until


class Fixture(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        raw = self.rfile.read(int(self.headers.get("Content-Length", 0)))
        self.server.requests.append((self.path, raw))
        if b"start-mixed-test" not in raw:
            self.send_error(400, "End of fixture")
            return
        assert b"tuty_send" in raw
        assert self.server.release.wait(15)
        call = {"index": 0, "id": "fixture-call", "type": "function",
                "function": {"name": "tuty_send", "arguments": json.dumps({"text": "mixed-reply"})}}
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        if b"fixture-call" in raw or b"busy-follow-up" in raw:
            steps = [({"role": "assistant", "content": "Done"}, None), ({}, "stop")]
        else:
            steps = [({"role": "assistant", "tool_calls": [call]}, None), ({}, "tool_calls")]
        for delta, reason in steps:
            payload = {"id": "fixture", "model": "test", "object": "chat.completion.chunk",
                       "choices": [{"index": 0, "delta": delta, "finish_reason": reason}]}
            self.wfile.write(f"data: {json.dumps(payload)}\n\n".encode())
        self.wfile.write(b"data: [DONE]\n\n")


def main():
    root = Path(tempfile.mkdtemp(prefix="tuty-mixed-", dir="/tmp")).resolve()
    print(root, flush=True)
    for name in ("pi", "opencode", "claude"):
        assert shutil.which(name), name
    model = ThreadingHTTPServer(("127.0.0.1", 0), Fixture)
    model.requests = []
    model.release = Event()
    thread = Thread(target=model.serve_forever, daemon=True)
    thread.start()
    url = f"http://127.0.0.1:{model.server_port}"
    env = dict(HOME=str(root), PATH=os.environ["PATH"], SHELL="/bin/sh", PI_OFFLINE="1",
               XDG_CONFIG_HOME=str(root/"config"), XDG_DATA_HOME=str(root/"data"),
               XDG_CACHE_HOME=str(root/"cache"), XDG_STATE_HOME=str(root/"state"),
               ANTHROPIC_BASE_URL=url, ANTHROPIC_AUTH_TOKEN="fixture",
               CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1", CLAUDE_CONFIG_DIR=str(root/".claude"))
    (root/".claude").mkdir()
    (root/".claude/.claude.json").write_text(json.dumps({
        "hasCompletedOnboarding": True, "theme": "dark",
        "projects": {str(root/"claude"): {"hasTrustDialogAccepted": True}}}))
    (root/".pi/agent").mkdir(parents=True)
    (root/".pi/agent/models.json").write_text(json.dumps({"providers": {"fixture": {
        "api": "openai-completions", "baseUrl": url + "/v1", "apiKey": "fixture",
        "models": [{"id": "test"}]}}}))
    env["OPENCODE_CONFIG_CONTENT"] = json.dumps({
        "model": "fixture/test", "enabled_providers": ["fixture"], "provider": {
            "fixture": {"npm": "@ai-sdk/openai-compatible", "name": "Fixture",
                        "options": {"baseURL": url + "/v1", "apiKey": "fixture"},
                        "models": {"test": {"name": "Test"}}}}})
    socket = root/"control.sock"
    app = AppProcess(socket, env=env)
    wire = Wire(socket)

    def cli(*args):
        return json.loads(subprocess.check_output([BIN/"tuty", "--socket", socket, "--json", *args],
                                                  timeout=8, cwd=root) or b"null")

    try:
        for target in ("claude", "opencode"):
            project = root/target
            project.mkdir()
            workspace = cli("workspace", "new", str(project))
            left = wire.request("launch", {"workspace": workspace, "placement": {"placement": "tab"},
                                          "program": "/bin/sh", "args": []})["value"]["session"]["id"]
            right = cli("session", "split", "launch", "--target", left, "--", str(BIN/"tuty"),
                        "agent", "pi", "--peer", left, "--", "--model", "fixture/test")["session"]["id"]
            command = shlex.join(["exec", str(BIN/"tuty"), "agent", target, "--peer", right])
            cli("session", "type", command, "--id", left, "--enter")
            def text():
                return cli("session", "text", left, "--all")
            try:
                until(lambda: ("❯" if target == "claude" else "Tuty ·") in text(), timeout=25)
                cli("session", "type", "untouched-draft", "--id", left)
                model.requests.clear()
                model.release.clear()
                cli("msg", "send", "--as", left, "--to", right, "start-mixed-test")
                until(lambda: any(b"start-mixed-test" in raw for _, raw in model.requests))
                cli("msg", "send", "--as", left, "--to", right, "busy-follow-up")
                until(lambda: not cli("msg", "read", "--as", right)["messages"])
                model.release.set()
                until(lambda: any(b"Peer: busy-follow-up" in raw for _, raw in model.requests), timeout=15)
                until(lambda: any(b"Peer: mixed-reply" in raw for _, raw in model.requests), timeout=25)
                until(lambda: "untouched-draft" in text())
                assert not cli("msg", "read", "--as", left)["messages"]
                print("Pi ->", target, "passed", flush=True)
            except Exception:
                print(text()[-700:], cli("session", "text", right, "--all")[-500:],
                      [(path, len(raw)) for path, raw in model.requests])
                raise
            cli("session", "close", "--target", left, "--force")
    finally:
        wire.close()
        app.terminate()
        app.wait(timeout=8)
        model.shutdown()
        model.server_close()
        thread.join(timeout=3)


if __name__ == "__main__":
    main()
