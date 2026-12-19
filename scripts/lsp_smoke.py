#!/usr/bin/env python3
"""Exercise real gopls and rust-analyzer via the native editor on local fixtures."""
import json
import os
from pathlib import Path
import shlex
import subprocess
import sys
import tempfile
from unittest.mock import patch

from smoke import BIN, Window, Wire, until


def requests():
    stream = sys.stdin.buffer
    while header := stream.readline():
        lines = [header]
        while lines[-1].strip():
            lines.append(stream.readline())
        length = next(int(line.split(b":", 1)[1]) for line in lines if line.lower().startswith(b"content-length:"))
        body = stream.read(length)
        yield b"".join(lines) + body, json.loads(body)


def observe(executable, root):
    """Forward requests intact, recording only LSP method names and process exit."""
    with subprocess.Popen([executable], stdin=subprocess.PIPE) as child:
        with (Path(root) / f"{child.pid}.lsp").open("w", buffering=1) as log:
            try:
                for frame, request in requests():
                    child.stdin.write(frame)
                    child.stdin.flush()
                    method = request.get("method")
                    if method:
                        print(method, file=log)
            finally:
                child.stdin.close()
                try:
                    print("status", child.wait(timeout=4), file=log)
                except subprocess.TimeoutExpired:
                    child.kill()
                    raise


def delayed_server(mode, directory):
    """Reply to the first definition only during shutdown; gate the final exit."""
    root = Path(directory)
    retired = mode == "restart" and not any(root.glob("*.lsp"))
    pending = None

    def reply(request, value):
        body = json.dumps({"jsonrpc": "2.0", "id": request["id"], "result": value}).encode()
        sys.stdout.buffer.write(f"Content-Length: {len(body)}\r\n\r\n".encode() + body)
        sys.stdout.buffer.flush()

    def location(name):
        start = {"line": 0, "character": 0}
        return {"uri": Path(name).resolve().as_uri(), "range": {"start": start, "end": start}}

    with (root / f"{os.getpid()}.lsp").open("w", buffering=1) as log:
        for _, request in requests():
            method = request["method"]
            print(method, file=log)
            if method == "initialize":
                reply(request, {"capabilities": {"textDocumentSync": 1, "definitionProvider": True}})
            elif method == "textDocument/definition":
                if retired:
                    pending = request
                else:
                    reply(request, location("values.go"))
            elif method == "shutdown":
                if pending:
                    reply(pending, location("obsolete.go"))
                if not retired:
                    until((root / "release").exists, timeout=10)
                reply(request, None)
            elif method == "exit":
                return


def assert_stopped(trace, *, observed=True):
    expected = ["shutdown", "exit"]
    if observed:
        expected.append("status 0")
    until(lambda: expected[-1] in trace.read_text().splitlines(), timeout=12)
    lines = trace.read_text().splitlines()
    assert lines[-len(expected):] == expected, lines[-8:]

    def gone():
        try:
            os.kill(int(trace.stem), 0)
        except ProcessLookupError:
            return True
        return False

    until(gone, timeout=2)


def project(root, lang):
    path = root / f"probe({lang})"
    path.mkdir()
    if lang == "rust":
        (path / "Cargo.toml").write_text('[package]\nname = "probe"\nversion = "0.1.0"\nedition = "2021"\n')
        directory = path / "src"
        directory.mkdir()
        (directory / "values.rs").write_text("/// Returns the test value.\npub fn answer() -> i32 { 42 }\n")
        main = directory / "main.rs"
        main.write_text('mod values;\nfn main() {\n    let _ = "🦀"; let _ = values::answer();\n    let _ = missing;\n}\n')
        return path, main, "rust-analyzer", "2:8"
    (path / "go.mod").write_text("module example.test/probe\n\ngo 1.22\n")
    (path / "values.go").write_text("package main\n\n// Returns the test value.\nfunc answer() int { return 42 }\n")
    main = path / "main.go"
    main.write_text('package main\nfunc main() {\n    _ = "🦀"; _ = answer()\n    _ = missing\n}\n')
    return path, main, "gopls", "4:6"


def many_files(root, workspace, command, label, text):
    # A slow initialize leaves the bounded queue unread. The 65th editor has a
    # declaration known only to its unsaved overlay.
    for n in range(65):
        body = f"package main\nconst F{n:03} = {n}\n"
        if n == 0:
            body += "const Need = Edited\n"
        (workspace / f"f{n:03}.go").write_text(body)

    def visit(n):
        command("key cmd-p")
        until(lambda: command("find role:textinput within=project-editor")["elements"])
        command(f"type delay=1 f{n:03}.go")
        until(lambda: f"f{n:03}.go" in label("editor-match-0"))
        command("key enter")
        until(lambda: f"const F{n:03}" in text())

    for n in range(65):
        visit(n)
    command("key cmd-down")
    command("type delay=1 const Edited = 1")
    until(lambda: "const Edited" in text())
    first, = root.glob("*.lsp")
    until(lambda: first.read_text().count("textDocument/didOpen") == 65)
    command("key cmd-alt-shift-l")
    second = until(lambda: next((p for p in root.glob("*.lsp") if p != first), None))
    assert_stopped(first)
    until(lambda: second.read_text().count("textDocument/didOpen") == 65, timeout=30)
    visit(0)
    until(lambda: label("language-server") == "gopls")
    command("key cmd-up down down cmd-right left left f12")
    until(lambda: "const Edited" in text())
    assert "Edited" not in (workspace / "f064.go").read_text()
    command("key cmd-s")
    until(lambda: "Edited" in (workspace / "f064.go").read_text())
    for n in range(65):
        command("key cmd-w")
        until(lambda: second.read_text().count("textDocument/didClose") > n)
    assert_stopped(second)
    print("gopls resolved a definition from the 65th unsaved file after restart.", flush=True)


def system_quit(window):
    # Target only the GUI process launched by this fixture.
    subprocess.run(["osascript", "-l", "JavaScript", "-e", """
        function run(argv) {
            ObjC.import('AppKit')
            const app = $.NSRunningApplication.runningApplicationWithProcessIdentifier(Number(argv[0]))
            if (!app.terminate) throw Error('NSRunningApplication.terminate failed')
        }
    """, str(window.process.pid)], check=True, timeout=8)


def check_quit(root, mode, window, text, label):
    command = window.command
    until(lambda: label("language-server") == "gopls")
    current, = root.glob("*.lsp")
    if mode == "restart":
        command("key f12")
        until(lambda: "textDocument/definition" in current.read_text())
        command("key cmd-alt-shift-l")
        assert_stopped(current, observed=False)
        retired = current
        current = until(lambda: next((p for p in root.glob("*.lsp") if p != retired), None))
        until(lambda: "textDocument/didOpen" in current.read_text())
        command("frame 6")
        assert "🦀" in text(), f"retired server changed document to {text()!r}"
        command("key f12")
        until(lambda: "Returns the test value" in text())
        until(lambda: current.read_text().count("textDocument/didOpen") >= 2)
        assert current.read_text().count("textDocument/didOpen") == 2

    if mode == "system":
        command("key cmd-down")
        command("type delay=2 // keep draft")
        until(lambda: "keep draft" in text())
        system_quit(window)

        def editor_focused():
            items = command("find role:multilinetextinput within=project-editor")["elements"]
            return any(e["focused"] for e in items)

        # GPUI's fallback prompt has no accessibility labels. In the fixed
        # 1000 x 700 hidden window Cancel is the second, centered button.
        until(lambda: not editor_focused())
        command("click 500 377")
        until(editor_focused)
        assert "keep draft" in text()
        assert "shutdown" not in current.read_text()
        command("key cmd-s")
        until(lambda: "textDocument/didSave" in current.read_text())
        print("Canceled system quit preserved the buffer and its server.", flush=True)
    if mode.startswith("system"):
        system_quit(window)
    elif mode == "driver":
        # GPUI initiates this request on the same dispatch queue as its tasks.
        command("quit", allow_disconnect=True)
    else:
        command("key cmd-q", allow_disconnect=True)
    until(lambda: "shutdown" in current.read_text())
    if not mode.endswith("hung"):
        try:
            window.process.wait(timeout=0.35)
            raise AssertionError("Tuty exited without waiting for the language server")
        except subprocess.TimeoutExpired:
            (root / "release").touch()
    assert window.process.wait(timeout=7) == 0
    if mode.endswith("hung"):
        assert "exit" not in current.read_text()
        try:
            os.kill(int(current.stem), 0)
        except ProcessLookupError:
            print("Quit reaped a stalled server within the deadline.")
            return
        raise AssertionError("Tuty left a stalled language server running")
    assert_stopped(current, observed=False)
    print(f"Verified {mode} with a delayed LSP reply.")


def run(lang, *, missing=False, many=False, delayed=None):
    root = Path(tempfile.mkdtemp(prefix="tuty-language-", dir="/tmp"))
    print(f"{lang} artifacts: {root}", flush=True)
    workspace, source, server_name, definition = project(root, lang)
    if delayed:
        (workspace / "obsolete.go").write_text("package main\n// obsolete definition\n")
    socket = root / "control.sock"
    server = subprocess.Popen([BIN / "tuty-server", "--socket", socket])
    window = wire = None
    try:
        until(socket.exists)
        wire = Wire(socket)
        wire.request("layout", {"action": "create_workspace", "root": str(workspace)})
        key = "TUTY_GOPLS" if lang == "go" else "TUTY_RUST_ANALYZER"
        launcher = root / "observe"
        if not missing:
            args = [sys.executable, "-B", str(Path(__file__).resolve())]
            args += ["--delayed", delayed, str(root)] if delayed else ["--observe", os.getenv(key, server_name), str(root)]
            launcher.write_text("#!/bin/sh\nexec " + shlex.join(args) + "\n")
            launcher.chmod(0o700)
        with patch.dict(os.environ, {key: str(launcher)}):
            window = Window(root, None)
        command = window.command

        def shown(element):
            return command("find id:" + element)["elements"]

        def label(element):
            items = shown(element)
            return items[0]["label"] if items else ""

        def screenshot(name):
            command(f"screenshot {root / name}.png")

        def text():
            items = command("find role:multilinetextinput within=project-editor")["elements"]
            return items[0]["value"] if items else ""

        def open_source():
            command("key cmd-p")
            until(lambda: command("find role:textinput within=project-editor")["elements"])
            command("type delay=1 " + source.name)
            until(lambda: shown("editor-match-0"))
            command("key enter")
            until(lambda: "🦀" in text())
            until(lambda: label("language-server"))

        until(lambda: shown("terminal"))
        if many:
            return many_files(root, workspace, command, label, text)
        open_source()
        if delayed:
            return check_quit(root, delayed, window, text, label)
        if missing:
            until(lambda: "offline" in label("language-server"))
            command("key cmd-down")
            command("type delay=2 // still editable")
            command("key cmd-s")
            until(lambda: "still editable" in source.read_text())
            print("Missing server reported, edits saved.")
            return
        until(lambda: "issue" in label("language-server") or "offline" in label("language-server"), timeout=60)
        print("Server:", label("language-server"), flush=True)
        assert "issue" in label("language-server")
        command("key f8")
        until(lambda: label("editor-position").startswith("4:"))
        screenshot("diagnostic")
        assert "missing" in label("issue-0"), label("issue-0")
        command("key cmd-shift-right")
        # rust-analyzer may defer unresolved-name diagnostics to cargo check on save.
        # A syntax error is diagnosed directly in an unsaved overlay.
        replacement = "1 + ;" if lang == "rust" else "missingAgain"
        command("type delay=2 " + replacement)
        if lang == "rust":
            until(lambda: "expected expression" in label("issue-0").lower(), timeout=15)
        else:
            until(lambda: "missingAgain" in label("issue-0"), timeout=15)
        screenshot("unsaved")
        assert replacement not in source.read_text()
        command("key cmd-left cmd-shift-right backspace")
        until(lambda: label("language-server") == server_name)
        command("key cmd-s")
        until(lambda: "missing" not in source.read_text())
        command("key cmd-up down down cmd-left")
        prefix = source.read_text().splitlines()[2].split("answer")[0]
        command("key " + " ".join(["right"] * (len(prefix) + 1)))
        until(lambda: label("editor-position") == f"3:{len(prefix) + 2}")
        command("key cmd-k")
        until(lambda: shown("hover-popover-content"))
        screenshot("hover")
        command("key escape f12")
        until(lambda: "Returns the test value" in text())
        screenshot("definition")
        assert label("editor-position") == definition, label("editor-position")
        first, = root.glob("*.lsp")
        until(lambda: first.read_text().count("textDocument/didOpen") == 2)
        assert first.read_text().count("textDocument/didSave") == 1
        command("key cmd-alt-shift-l")
        second = until(lambda: next((p for p in root.glob("*.lsp") if p != first), None))
        assert_stopped(first)
        until(lambda: second.read_text().count("textDocument/didOpen") == 2, timeout=30)
        command("key cmd-w")
        until(lambda: "🦀" in text() and "textDocument/didClose" in second.read_text())
        assert "shutdown" not in second.read_text()
        os.kill(int(second.stem), 0)
        command("key cmd-w")
        assert_stopped(second)
        assert second.read_text().count("textDocument/didClose") == 2
        open_source()
        until(lambda: label("language-server") == server_name, timeout=30)
        third = until(lambda: next((p for p in root.glob("*.lsp") if p not in (first, second)), None))
        until(lambda: "textDocument/didOpen" in third.read_text())
        command("key cmd-q", allow_disconnect=True)
        assert window.process.wait(timeout=7) == 0
        assert_stopped(third)
        assert "textDocument/didClose" in third.read_text()
        print(f"{server_name} verified diagnostics, hover, definition, restart, last close and quit.")
    except Exception:
        if window and window.process.poll() is None:
            screenshot("failure")
            print(label("language-server"), label("editor-position"), repr(text()), flush=True)
        raise
    finally:
        if delayed:
            (root / "release").touch(exist_ok=True)
        try:
            if window:
                window.close(force=sys.exc_info()[0] is not None)
        finally:
            if window and window.process.poll() is None:
                window.close(force=True)
            if wire:
                wire.close()
            server.terminate()
            server.wait(timeout=8)


if __name__ == "__main__":
    if sys.argv[1:2] == ["--delayed"]:
        delayed_server(*sys.argv[2:])
        sys.exit(0)
    if sys.argv[1:2] == ["--observe"]:
        observe(*sys.argv[2:])
        sys.exit(0)
    if sys.argv[1:] == ["--many"]:
        run("go", many=True)
    elif sys.argv[1:] == ["--lifecycle"]:
        for mode in ("restart", "quit", "hung"):
            run("go", delayed=mode)
        if sys.platform == "darwin":
            for mode in ("driver", "system", "system-hung"):
                run("go", delayed=mode)
    else:
        run("go")
        run("rust")
        run("go", missing=True)
