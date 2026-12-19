#!/usr/bin/env python3
"""Exercise real gopls and rust-analyzer via the native editor on local fixtures."""
from pathlib import Path
import os
import subprocess
import tempfile

from smoke import BIN, Window, Wire, until


def project(root, lang):
    path = root / lang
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


def run(lang, *, missing=False):
    root = Path(tempfile.mkdtemp(prefix="tuty-language-", dir="/tmp"))
    print(f"{lang} artifacts: {root}", flush=True)
    workspace, source, server_name, definition = project(root, lang)
    socket = root / "control.sock"
    server = subprocess.Popen([BIN / "tuty-server", "--socket", socket])
    window = wire = None
    try:
        until(socket.exists)
        wire = Wire(socket)
        wire.request("layout", {"action": "create_workspace", "root": str(workspace)})
        if missing:
            os.environ["TUTY_GOPLS"] = str(root / "absent")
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

        until(lambda: shown("terminal"))
        command("key cmd-p")
        until(lambda: command("find role:textinput within=project-editor")["elements"])
        command("type delay=1 " + source.name)
        until(lambda: shown("editor-match-0"))
        command("key enter")
        until(lambda: "🦀" in text())
        until(lambda: label("language-server"))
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
        command("wait 650")
        screenshot("hover")
        command("key escape f12")
        until(lambda: "Returns the test value" in text())
        screenshot("definition")
        assert label("editor-position") == definition, label("editor-position")
        print(f"{server_name} diagnosed an error, cleared it and navigated across files after an emoji.")
    except Exception:
        if window and window.process.poll() is None:
            screenshot("failure")
            print(label("language-server"), label("editor-position"), repr(text()), flush=True)
        raise
    finally:
        if window:
            window.close(force=True)
        if wire:
            wire.close()
        server.terminate()
        server.wait(timeout=8)


if __name__ == "__main__":
    run("go")
    run("rust")
    run("go", missing=True)
