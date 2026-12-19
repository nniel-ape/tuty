#!/usr/bin/env python3
"""Exercise the native Git surface and Editor on a private macOS workspace."""
import os
import shutil
import subprocess
from unittest.mock import patch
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


def controlled_window(root):
    # Pause just one Git operation for a deterministic focus or refresh race.
    # Only the test window inherits this PATH.
    shim = root / "git"
    shim.write_text("""#!/bin/sh
for arg in "$@"; do
    case "$arg" in
        status) gate=status;;
        --unified=0) gate=location;;
        *) continue;;
    esac
    if test -f "$TEST_ROOT/$gate"; then
        touch "$TEST_ROOT/$gate.waiting"
        n=0
        while test -f "$TEST_ROOT/$gate" && test "$n" -lt 400; do
            sleep .02
            n=$((n + 1))
        done
    fi
done
exec "$TEST_GIT" "$@"
""")
    shim.chmod(0o755)
    with patch.dict(os.environ, PATH=f"{root}:{os.environ['PATH']}",
                    TEST_GIT=shutil.which("git"), TEST_ROOT=str(root)):
        return Window(root, None)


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
        window = controlled_window(root)
        regressions = []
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
        command("key cmd-up enter enter enter")
        modified = "\n\n\n" + working
        until(lambda: any(e["value"] == modified for e in inputs()))
        command("key cmd-alt-g")
        until(lambda: shown("git-diff") and not shown("git-loading"))
        command(f"click {x} {y} mods=cmd")
        until(lambda: any(e["focused"] and e["value"] == modified for e in inputs()))
        command("type delay=2 /*jump*/")
        command("key cmd-s")
        until(lambda: source.read_text() != working)
        if source.read_text() != modified.replace('    "Welcome"', '/*jump*/    "Welcome"'):
            regressions.append(f"Did not map the dirty buffer: {source.read_text()!r}")
        assert git(project, "show", ":src/hello.rs") == staged.rstrip()
        print("Checked a staged diff against both a changed worktree and a dirty buffer.")
        command("key cmd-alt-g")
        until(lambda: shown("git-diff") and not shown("git-loading"))
        extensions = {s["extension"]["key"]: s["id"] for s in tree()["surfaces"] if s.get("extension")}
        assert set(extensions) == {"editor", "git"}
        (project / "x.bin").write_bytes(b"\0\xff")
        (project / "y.txt").touch()
        (root / "status").touch()
        command("key cmd-r")
        until((root / "status.waiting").exists)
        command("click id:git-full")
        (root / "status").unlink()
        until(lambda: not shown("git-loading"))
        if not shown("git-file-4"):
            regressions.append("Full context interrupted status refresh")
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
        command("click id:git-file-4")
        until(lambda: shown("git-file-4")[0]["selected"] and shown("git-diff") and not shown("git-loading"))
        active = tree()["tree"]["workspaces"][0]
        layout("move", surface=extensions["git"], placement={"placement": "right", "tab": active["active_tab"]})
        until(lambda: shown("terminal") and shown("split-divider") and shown("git-diff") and not shown("git-loading"))
        # A deferred Git line lookup must not open another surface after the
        # user has resumed work in the other half of the split.
        bounds = shown("git-diff")[0]["bounds"]
        (root / "location").touch()
        command(f'click {round(bounds["x"] + bounds["width"] * .73)} {round(bounds["y"] + 54)} mods=cmd')
        until((root / "location.waiting").exists)
        command("click id:terminal")
        until(lambda: tree()["tree"]["workspaces"][0]["tabs"][0]["focus"] == terminal["surface"])
        (root / "location").unlink()
        until(lambda: not shown("git-loading"))
        command("frame 5")
        if shown("terminal"):
            window.type(f"touch {root / 'still-focused'}")
        until(lambda: (root / "still-focused").exists() or shown("project-editor"))
        if shown("project-editor") or not shown("terminal"):
            regressions.append("Late Git lookup stole terminal focus")
        layout("move", surface=extensions["git"], placement={"placement": "overlay"})
        until(lambda: shown("git-diff") and not shown("git-loading"))
        conflict = project / "conflict.txt"
        for branch, content in [("main", "base"), ("incoming", "theirs"), ("main", "ours")]:
            if content == "theirs":
                git(project, "switch", "-qc", branch)
            elif content == "ours":
                git(project, "switch", "-q", branch)
            conflict.write_text("".join(f"{content} line {i}\n" for i in range(90)))
            git(project, "add", ".")
            git(project, "commit", "-qm", content)
        merged = subprocess.run(["git", "-C", project, "merge", "--no-edit", "incoming"],
                                capture_output=True, timeout=10)
        assert merged.returncode == 1 and "<<<<<<<" in conflict.read_text()
        command("key cmd-r")
        until(lambda: shown("git-file-0") and "Conflicts" in shown("git-file-0")[0]["label"]
              and not shown("git-loading"))
        until(lambda: shown("git-diff"))
        bounds = shown("git-diff")[0]["bounds"]
        x, y = round(bounds["x"] + 98), round(bounds["y"] + 98)
        command(f"scroll {x} {y} 0 -18 line")
        screenshot("conflict-scrolled")
        locations = []
        for attempt in range(2):
            command(f"click {x} {y} mods=cmd")
            until(lambda: any(e["focused"] and e["value"] == conflict.read_text() for e in inputs()))
            command("type delay=2 MARKER")
            content = until(lambda: next((e["value"] for e in inputs() if "MARKER" in e["value"]), None))
            locations.append(content.split("MARKER")[0].count("\n") + 1)
            command("key cmd-z")
            until(lambda: any(e["value"] == conflict.read_text() for e in inputs()))
            command("key cmd-alt-g")
            until(lambda: shown("git-diff") and not shown("git-loading"))
            screenshot(f"conflict-return-{attempt}")
        if locations[0] <= 15:
            regressions.append(f"Did not jump to the selected conflict line: {locations}")
        if locations[0] != locations[1]:
            regressions.append(f"Conflict viewport reset after reveal: {locations}")
        print("Conflict line targets before and after restoring Git", locations)
        command("key cmd-shift-j")
        until(lambda: shown("terminal"))
        assert any(s["session"] == terminal["session"]["id"] for s in tree()["surfaces"])
        print("Git and Editor kept separate surfaces and returned to the same shell.")
        assert not regressions, regressions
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
