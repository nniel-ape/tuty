#!/usr/bin/env python3
"""Exercise the native Git surface and Editor on a private macOS workspace."""
import subprocess
import tempfile
from pathlib import Path

from smoke import BIN, Window, Wire, until


def git(root, *args):
    return subprocess.check_output(
        ["git", "-C", root, *args], text=True, timeout=10
    ).rstrip()


def setup(repo):
    git(repo, "init", "-q", "-b", "main")
    for key, value in {
        "user.name": "Tuty Smoke",
        "user.email": "test@example.invalid",
        "core.hooksPath": "/dev/null",
        "commit.gpgSign": "false",
        "core.autocrlf": "false",
    }.items():
        git(repo, "config", key, value)


def main():
    root = Path(tempfile.mkdtemp(prefix="tuty-git-", dir="/tmp"))
    print(f"Git artifacts: {root}", flush=True)
    project = root / "Project"
    project.mkdir()
    sock = root / "control.sock"
    server = subprocess.Popen([BIN / "tuty-server", "--socket", sock])
    window = wire = None
    try:
        until(sock.exists)
        wire = Wire(sock)

        def layout(action, **arguments):
            return wire.request("layout", {"action": action, **arguments})["value"]

        def tree():
            return wire.request("tree", {"revision": None})["value"]

        workspace = layout("create_workspace", root=str(project))["tree"]["active"]
        terminal = wire.request("launch", dict(
            workspace=workspace, placement={"placement": "tab"},
            name="Shell", program="/bin/sh", args=[],
        ))["value"]
        window = Window(root, None)
        command = window.command

        def shown(element):
            return command("find id:" + element)["elements"]

        def inputs():
            return command("find role:multilinetextinput within=project-editor")["elements"]

        def screenshot(name):
            command("frame 3")
            command(f"screenshot {root / name}.png")

        until(lambda: shown("terminal"))
        command("key cmd-alt-g")
        until(lambda: shown("git-error"))
        screenshot("no-repo")

        setup(project)
        source = project / "src" / "hello.rs"
        source.parent.mkdir()
        original = 'fn greeting() -> &\'static str {\n    "Hello"\n}\n'
        source.write_text(original)
        git(project, "add", "src")
        git(project, "commit", "-qm", "Start greeting service")
        staged = original.replace("Hello", "Welcome")
        source.write_text(staged)
        git(project, "add", "src")
        working = "// Local revision\n" + staged
        source.write_text(working)
        (project / "todo.md").write_text("# Tasks\n\n" + "".join(f"- Task {i}\n" for i in range(120)))
        command("key cmd-r")
        until(lambda: shown("git-diff") and shown("git-file-2"))
        assert not shown("git-error")
        assert shown("git-path")[0]["label"] == "src/hello.rs"
        screenshot("unstaged")
        command("key down")
        until(lambda: shown("git-path")[0]["label"] == "todo.md" and shown("git-diff"))
        command("move 530 350")
        screenshot("changes")
        command("scroll 530 350 0 -18 line")
        screenshot("scrolled")
        assert (root / "changes.png").read_bytes() != (root / "scrolled.png").read_bytes()
        command("key cmd-shift-j")
        until(lambda: shown("terminal"))
        command("key cmd-shift-j")
        until(lambda: shown("git-diff") and not shown("git-loading"))
        screenshot("reopened")
        bounds = shown("git-diff")[0]["bounds"]
        command(f'click {round(bounds["x"] + 145)} {round(bounds["y"] + 65)} mods=cmd')
        until(lambda: any(e["focused"] and "Task 119" in e["value"] for e in inputs()))
        command("type delay=2 SCROLLED")
        draft = until(lambda: next((e["value"] for e in inputs() if "SCROLLED" in e["value"]), None))
        line = draft.split("SCROLLED")[0].count("\n")
        assert line > 15, f"scroll position reset on reopen: line {line}"
        print(f"After reopening the scrolled diff, Command-click reached line {line + 1}.")
        command("key cmd-alt-g")
        until(lambda: shown("git-diff") and not shown("git-loading"))
        command("click id:git-file-2")
        until(lambda: shown("git-file-2")[0]["selected"] and shown("git-diff"))
        screenshot("staged")
        command("key cmd-shift-d")
        screenshot("split")
        bounds = shown("git-diff")[0]["bounds"]
        x = round(bounds["x"] + bounds["width"] * .68)
        y = round(bounds["y"] + 54)
        command(f"click {x} {y} mods=cmd")

        until(lambda: shown("project-editor") and any(e["focused"] and e["value"] == working for e in inputs()))
        command("type delay=2 /*jump*/")
        command("key cmd-s")
        until(lambda: source.read_text() != working)
        assert source.read_text() == working.replace('    "Welcome"', '/*jump*/    "Welcome"'), source.read_text()
        assert git(project, "show", ":src/hello.rs") == staged.rstrip()
        print("Command-click mapped an index line through a working copy insertion.")
        command("key cmd-alt-g")
        until(lambda: shown("git-diff") and not shown("git-loading"))
        extensions = {s["extension"]["key"]: s["id"] for s in tree()["surfaces"] if s.get("extension")}
        assert set(extensions) == {"editor", "git"}
        (project / "x.bin").write_bytes(b"\0\xff")
        (project / "y.txt").touch()
        command("key cmd-r")
        until(lambda: shown("git-file-4") and not shown("git-loading"))
        for index, name in [(2, "binary"), (3, "empty")]:
            command(f"click id:git-file-{index}")
            until(lambda: shown(f"git-file-{index}")[0]["selected"] and not shown("git-loading"))
            assert not shown("git-error")
            screenshot(name)
        command("key cmd-alt-e")
        until(lambda: shown("project-editor") and any(e["focused"] for e in inputs()))
        command("key cmd-w")
        until(lambda: any(e["value"] == draft for e in inputs()))
        command("key cmd-s")
        until(lambda: (project / "todo.md").read_text() == draft)
        command("key cmd-alt-g")
        until(lambda: shown("git-diff") and not shown("git-loading"))
        assert {s["extension"]["key"]: s["id"] for s in tree()["surfaces"] if s.get("extension")} == extensions
        command("key cmd-shift-j")
        until(lambda: shown("terminal"))
        assert any(s["session"] == terminal["session"]["id"] for s in tree()["surfaces"])
        print("Git and Editor kept separate surfaces and returned to the same shell.")
    except Exception:
        if window and window.process.poll() is None:
            screenshot("failure")
            for name in ("git-error", "git-path", "git-file-2", "git-diff"):
                print(name, shown(name))
        raise
    finally:
        if window:
            window.close(force=True)
        if wire:
            wire.close()
        server.terminate()
        server.wait(timeout=8)


if __name__ == "__main__":
    main()
