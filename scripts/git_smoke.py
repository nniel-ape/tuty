#!/usr/bin/env python3
"""Exercise the native Git surface and Editor on a private macOS workspace."""
import argparse
import fcntl
import os
import shutil
import subprocess
import tempfile
from pathlib import Path

from smoke import AppProcess, BIN, Window, Wire, until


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


def controlled_environment(root, environment):
    # Pause just one Git operation for a deterministic focus or refresh race.
    # Only the test application inherits this PATH.
    shim = root / "git"
    shim.write_text("""#!/bin/sh
for arg in "$@"; do
    case "$arg" in
        status) gate=status;;
        fetch) gate=fetch;;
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
    return dict(environment, PATH=f"{root}:{environment['PATH']}",
                TEST_GIT=shutil.which("git"), TEST_ROOT=str(root))


def lazygit_workflow(root, wire, window):
    """Drive the installed Lazygit through Tuty. Only the local remote is reachable."""
    local = root / "with space"
    remote = root / "remote.git"
    local.mkdir()
    setup(local)
    git(root, "init", "--bare", "-b", "main", str(remote))
    git(local, "remote", "add", "origin", str(remote))
    (local / "notes").write_text("original\n")
    git(local, "add", "notes")
    git(local, "commit", "-qm", "Initial")
    git(local, "push", "-u", "origin", "main")
    git(local, "branch", "topic")
    (local / "notes").write_text("local change\n")
    # Keep both the workspace and the project path distinct from the first fixture.
    layout = wire.request("layout", {"action": "create_workspace", "root": str(local)})["value"]
    workspace = layout["tree"]["active"]
    command = window.command

    def shown(name):
        return command(f"find id:{name}")["elements"]

    def current():
        return wire.request("tree", {"revision": None})["value"]

    def tool_session():
        state = current()
        project = next(w for w in state["tree"]["workspaces"] if w["id"] == workspace)
        tool = next((t for t in project["tabs"] if t["name"] == "Lazygit"), None)
        if tool and project["active_tab"] == tool["id"]:
            return next(s["session"] for s in state["surfaces"] if s["id"] == tool["focus"])

    surface = until(lambda: next((s["id"] for s in current()["surfaces"]
                                  if Path(s["directory"]).resolve() == local.resolve()
                                  and s.get("session")), None))
    until(lambda: shown(f"pane-{surface}") and shown("terminal") and not shown("switching-terminal"))
    command("key cmd-alt-g")
    until(lambda: shown("git-path") and shown("git-path")[0]["label"] == "notes")
    command("click id:lazygit")
    session = until(tool_session)

    def contains(text):
        return text in wire.request("session_text", {"id": session, "scroll_offset": 0})["value"]

    until(lambda: shown("terminal") and contains("main") and
          (contains("local change") or contains("wrong project")))
    command("frame 3")
    command(f"screenshot {root / 'lazygit'}.png")
    command("key 2 space")
    def staged(repo):
        return git(repo, "diff", "--cached", "--name-only")

    unrelated = root / "Project"
    until(lambda: staged(local) or staged(unrelated))
    assert not staged(unrelated), "Lazygit staged a file in the server's inherited repository"
    assert staged(local) == "notes"
    command("key space")
    until(lambda: git(local, "diff", "--cached", "--name-only") == "")
    command("key space")
    until(lambda: git(local, "diff", "--cached", "--name-only") == "notes")
    command("key c")
    until(lambda: contains("Commit summary"))
    window.type("Commit from Tuty")
    until(lambda: git(local, "log", "-1", "--format=%s") == "Commit from Tuty")
    command("key shift-p")
    until(lambda: git(remote, "show", "main:notes") == "local change")
    other = root / "other"
    git(root, "clone", "-q", str(remote), str(other))
    (other / "notes").write_text("remote change\n")
    git(other, "add", "notes")
    git(other, "-c", "user.name=Other", "-c", "user.email=other@example.invalid",
        "commit", "-qm", "Upstream update")
    git(other, "push", "origin", "main")
    command("key 2 f")
    until(lambda: git(local, "show", "origin/main:notes") == "remote change")
    assert (local / "notes").read_text() == "local change\n"
    command("key p")
    until(lambda: (local / "notes").read_text() == "remote change\n")
    until(lambda: contains("Upstream") and contains("main ✓"))
    command("key 3 down")
    until(lambda: contains("Checkout:") and contains("(topic)"))
    command("key space")
    until(lambda: git(local, "branch", "--show-current") == "topic")
    command("key cmd-alt-g")
    until(lambda: shown("git-branch") and shown("git-branch")[0]["label"] == "topic")
    print("Lazygit in its own Tuty tab staged, unstaged, committed, pushed, fetched, pulled and switched branches.")


def native_write_workflow(root, wire, window):
    project, remote = root / "Native", root / "native-remote.git"
    project.mkdir()
    setup(project)
    git(root, "init", "--bare", "-b", "main", str(remote))
    git(project, "remote", "add", "origin", str(remote))
    (project / "notes").write_text("initial\n")
    git(project, "add", "notes")
    git(project, "commit", "-qm", "Initial")
    git(project, "push", "-u", "origin", "main")
    git(project, "branch", "topic")
    (project / "notes").write_text("native change\n")
    workspace = wire.request("layout", {"action": "create_workspace", "root": str(project)})["value"]["tree"]["active"]
    command = window.command

    def shown(name):
        return command(f"find id:{name}")["elements"]

    def tree():
        return wire.request("tree", {"revision": None})["value"]

    def result(message):
        return any(message in row["label"] for row in shown("git-result")) and not shown("git-loading")

    shell = until(lambda: next((s["id"] for s in tree()["surfaces"]
                                if s.get("session") and Path(s["directory"]).resolve() == project.resolve()), None))
    until(lambda: shown(f"pane-{shell}") and shown("terminal") and not shown("switching-terminal"))
    command("key cmd-alt-g")
    until(lambda: shown("git-path") and shown("git-path")[0]["label"] == "notes" and not shown("git-loading"))
    external = project / "outside.txt"
    external.write_text("preview line\n" * 50_001)
    until(lambda: any(row["label"].endswith("outside.txt") for row in shown("git-file-1"))
          and not shown("git-loading"))
    command("click id:git-file-1")
    until(lambda: any("50,000 lines" in row["label"] for row in shown("git-error")))
    assert not shown("git-diff")

    status_gate = root / "status"
    status_waiting = root / "status.waiting"
    status_waiting.unlink(missing_ok=True)
    status_gate.touch()
    try:
        command("click id:git-stage")
        until(status_waiting.exists)
        external.write_text("changed line\n" * 50_001)
    finally:
        status_gate.unlink(missing_ok=True)
    until(lambda: result("changed on disk"))
    assert git(project, "diff", "--cached", "--name-only") == ""
    command("click id:git-stage")
    until(lambda: result("File staged"))
    assert git(project, "diff", "--cached", "--name-only") == "outside.txt"
    assert git(project, "show", ":outside.txt").startswith("changed line\n")
    print("Stage rejected a stale file beyond the preview limit, then staged the refreshed version.")
    git(project, "reset", "-q", "--", "outside.txt")
    external.unlink()
    until(lambda: not shown("git-file-1") and not shown("git-loading")
          and shown("git-path")[0]["label"] == "notes")
    for action, message, staged in [("stage", "File staged", "notes"),
                                    ("unstage", "File unstaged", ""),
                                    ("stage", "File staged", "notes")]:
        command(f"click id:git-{action}")
        until(lambda: result(message))
        assert git(project, "diff", "--cached", "--name-only") == staged

    hooks = project / ".git/hooks"
    git(project, "config", "core.hooksPath", str(hooks))
    hook = hooks / "pre-commit"
    hook.write_text("#!/bin/sh\necho 'Expected hook rejection' >&2\nexit 1\n")
    hook.chmod(0o755)
    command("click id:git-commit")
    until(lambda: shown("git-message"))
    command("type delay=2 Native commit")
    command("click id:git-submit")
    until(lambda: result("Expected hook rejection"))
    assert any(e["value"] == "Native commit" for e in
               command("find role:textinput within=git-message")["elements"])

    # Exercise an accepted write while the initiating view is gone.
    gate, ready = root / "hold-commit", root / "hook-ready"

    def gate_hook(exit_code):
        ready.unlink(missing_ok=True)
        gate.touch()
        hook.write_text(f"""#!/bin/sh
touch "{ready}"
n=0
while test -e "{gate}" && test "$n" -lt 900; do
    sleep .02
    n=$((n + 1))
done
test ! -e "{gate}" || exit 1
[ {exit_code} -eq 0 ] || echo 'Delayed hook rejection' >&2
exit {exit_code}
""")

    gate_hook(1)
    command("click id:git-submit")
    until(ready.exists)
    active = next(w for w in tree()["tree"]["workspaces"] if w["id"] == workspace)
    tab = next(t for t in active["overlay"] if t["id"] == active["overlay_tab"])
    command(f"click id:close-tab-{tab['id']}")
    until(lambda: not any(s["id"] == tab["left"] for s in tree()["surfaces"])
          and not shown("git") and shown("terminal"))
    command("key cmd-alt-g")
    until(lambda: shown("git-writing"))
    gate.unlink()
    until(lambda: result("Delayed hook rejection"))
    command("click id:git-commit")
    assert until(lambda: any(e["value"] == "Native commit" for e in
                             command("find role:textinput within=git-message")["elements"]))

    # Use another isolated application profile against the same repository
    # to check the cross-process repository lock and completion refresh.
    second_root = root / "second"
    second_root.mkdir(mode=0o700)
    second_app = AppProcess(second_root / "control.sock")
    second_wire = Wire(second_root / "control.sock")
    second = None
    try:
        second_wire.request("layout", {"action": "create_workspace", "root": str(project)})
        second = Window(second_root, None)
        second.command("key cmd-alt-g")
        assert window.process.pid != second.process.pid
        second_shown = lambda name: second.command(f"find id:{name}")["elements"]
        until(lambda: second_shown("git-path"))
        (project / "other").write_text("untracked during commit\n")
        second.command("key cmd-r")
        until(lambda: second_shown("git-file-1") and not second_shown("git-loading"))
        second.command("click id:git-file-0")
        until(lambda: any(row["label"] == "other" for row in second_shown("git-path")))
        gate_hook(0)
        command("click id:git-submit")
        until(ready.exists)
        second.command("click id:git-stage")
        until(lambda: any("Another Tuty window" in row["label"] for row in second_shown("git-result")))
        assert git(project, "diff", "--cached", "--name-only") == "notes"
        gate.unlink()
        until(lambda: result("Commit created"))
        until(lambda: not second_shown("git-file-1") and not second_shown("git-loading"))
        assert git(project, "log", "-1", "--format=%s") == "Native commit"
        assert git(project, "status", "--porcelain") == "?? other"
    finally:
        gate.unlink(missing_ok=True)
        if second:
            second.disconnect()
        second_wire.close()
        second_app.terminate()
    command("click id:git-push")
    until(lambda: result("Push complete"))
    assert git(project, "rev-parse", "HEAD") == git(remote, "rev-parse", "main")

    (root / "fetch").touch()
    command("click id:git-pull")
    until((root / "fetch.waiting").exists)
    git(project, "switch", "topic")
    (root / "fetch").unlink()
    until(lambda: result("active branch changed"))
    assert git(project, "branch", "--show-current") == "topic"
    print("Native Git staged, unstaged, retained a rejected draft, recovered a rejected commit after closing the tab, synchronized two processes, pushed and rejected a stale pull.")

    # Normal app exit must keep the advisory lease until the accepted Git
    # command has actually finished, even after the last window closes.
    git(project, "add", "other")
    command("click id:refresh")
    until(lambda: any(row["label"] == "Staged · other" for row in shown("git-file-0"))
          and not shown("git-loading"))
    command("click id:git-commit")
    command("type delay=2 Commit during quit")
    gate_hook(0)
    command("click id:git-submit")
    until(ready.exists)

    def lease_is_held():
        with (project / ".git/tuty-write.lock").open("rb") as lock:
            try:
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                return True
            return False

    try:
        assert lease_is_held()
        command("key cmd-q", allow_disconnect=True)
        until(lambda: window.process.poll() is not None
              or not (command("windows", allow_disconnect=True) or {}).get("windows"))
        assert window.process.poll() is None, "Tuty exited while its Git hook was still running"
        assert lease_is_held(), "Tuty released the repository lease during normal quit"
    finally:
        gate.unlink(missing_ok=True)
    assert window.process.wait(timeout=8) == 0
    assert git(project, "log", "-1", "--format=%s") == "Commit during quit"
    assert not lease_is_held()
    print("Normal quit waited for the accepted commit and released the lease after it finished.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--lazygit", action="store_true", help="exercise the installed Lazygit in a Tuty tab")
    mode.add_argument("--native-writes", action="store_true", help="run only the native write workflow")
    args = parser.parse_args()
    root = Path(tempfile.mkdtemp(prefix="tuty-git-", dir="/tmp"))
    print(f"Git artifacts: {root}", flush=True)
    project = root / "Project"
    project.mkdir()
    sock = root / "control.sock"
    # Keep the optional TUI and all Git commands away from personal config and network remotes.
    os.environ.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull,
                      GIT_ALLOW_PROTOCOL="file", XDG_CONFIG_HOME=str(root / "config"),
                      XDG_STATE_HOME=str(root / "state"), XDG_CACHE_HOME=str(root / "cache"))
    for name in ("GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_COMMON_DIR",
                 "GIT_OBJECT_DIRECTORY", "GIT_ALTERNATE_OBJECT_DIRECTORIES", "GIT_PREFIX", "LG_CONFIG_FILE"):
        os.environ.pop(name, None)
    server_env = os.environ.copy()
    if args.lazygit:
        # A server started from a Git hook may inherit a different repository.
        setup(project)
        (project / "different.txt").write_text("original\n")
        git(project, "add", "different.txt")
        git(project, "commit", "-qm", "Unrelated project")
        (project / "different.txt").write_text("wrong project\n")
        server_env.update(GIT_DIR=str(project / ".git"), GIT_WORK_TREE=str(project),
                          GIT_INDEX_FILE=str(project / ".git/index"))
        config = root / "config/lazygit"
        config.mkdir(parents=True)
        (config / "config.yml").write_text(
            "git:\n  autoFetch: false\nupdate:\n  method: never\ndisableStartupPopups: true\n")
    server = AppProcess(sock, env=controlled_environment(root, server_env))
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
        if args.lazygit:
            lazygit_workflow(root, wire, window)
            return
        if args.native_writes:
            native_write_workflow(root, wire, window)
            return
        command("key cmd-alt-g")
        until(lambda: shown("git-error"))
        screenshot("no-repo")

        setup(project)
        (project / "README.md").write_text("# A first revision\n")
        git(project, "add", "README.md")
        git(project, "commit", "-qm", "Start project", "-m", "The first revision.")
        source = project / "src" / "hello.rs"
        source.parent.mkdir()
        original = 'fn greeting() -> &\'static str {\n    "Hello"\n}\n'
        source.write_text(original)
        git(project, "add", "src")
        git(project, "commit", "-qm", "Start greeting service")
        staged = original.replace("Hello", "Welcome")
        source.write_text(staged)
        git(project, "add", "src")
        working = "// Local revision\n" + staged + "// end\n// tail\n"
        source.write_text(working)
        (project / "todo.md").write_text("# Tasks\n\n" + "".join(f"- Task {i}\n" for i in range(120)))
        command("key cmd-r")
        until(lambda: shown("git-diff") and shown("git-file-2"))
        assert not shown("git-error")
        assert shown("git-path")[0]["label"] == "src/hello.rs"
        screenshot("unstaged")
        command("resize 540 630")
        command("frame 3")
        command("click id:history")
        until(lambda: shown("git-commit-1") and shown("git-file-0") and not shown("git-loading"))
        screenshot("history-narrow")
        command("click id:git-file-0")
        until(lambda: shown("git-diff") and not shown("git-commit-1"))
        command("key cmd-b")
        until(lambda: shown("git-commit-1"))
        command("resize 1000 700")
        command("frame 3")
        until(lambda: shown("git-commit-1") and shown("git-diff") and not shown("git-loading"))
        assert shown("git-commit-0")[0]["selected"]
        assert shown("git-message-0")[0]["label"] == "Start greeting service"
        assert shown("git-path")[0]["label"] == "src/hello.rs"
        screenshot("history")
        command("click id:git-commit-1")
        until(lambda: shown("git-message-1") and shown("git-diff") and not shown("git-loading"))
        assert "The first revision." in shown("git-message-1")[0]["label"]
        assert shown("git-path")[0]["label"] == "README.md"
        command("key cmd-r")
        until(lambda: shown("git-commit-1")[0]["selected"] and not shown("git-loading"))
        command("key alt-up")
        until(lambda: shown("git-message-0") and shown("git-diff") and not shown("git-loading"))
        command("key cmd-alt-y")
        until(lambda: not shown("git-commit-0") and shown("git-file-2") and not shown("git-loading"))
        print("Browsed two commits and their patches, refreshed the selection and returned to changes.")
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
        command("key cmd-down")
        command("type delay=2 DRAFT")
        until(lambda: any(e["value"] == working + "DRAFT" for e in inputs()))
        command("key cmd-up down cmd-right shift-down shift-down shift-down backspace")
        until(lambda: any(e["value"].count("\n") == working.count("\n") - 3 for e in inputs()))
        command("key cmd-z")
        until(lambda: any(e["value"] == working + "DRAFT" for e in inputs()))
        command("key cmd-alt-g")
        until(lambda: shown("git-diff") and not shown("git-loading"))
        command(f"click {x} {y} mods=cmd")
        until(lambda: any(e["focused"] and e["value"] == working + "DRAFT" for e in inputs()))
        command("type delay=2 REPLAY")
        after_undo = until(lambda: next((e["value"] for e in inputs() if "REPLAY" in e["value"]), None))
        if after_undo != working.replace('    "Welcome"', 'REPLAY    "Welcome"') + "DRAFT":
            regressions.append(f"Jump after partial undo: {after_undo!r}")
        command("key cmd-z cmd-down cmd-shift-left backspace")
        until(lambda: any(e["value"] == working for e in inputs()))

        working = "// external\n" * 5 + working
        source.write_text(working)
        command("key cmd-alt-g")
        until(lambda: shown("git-diff") and not shown("git-loading"))
        command(f"click {x} {y} mods=cmd")
        until(lambda: any(e["focused"] and e["value"] == working for e in inputs()))
        command("type delay=2 RELOADED")
        until(lambda: any(e["value"] == working.replace('    "Welcome"', 'RELOADED    "Welcome"')
                          for e in inputs()))
        command("key cmd-z")
        until(lambda: any(e["value"] == working for e in inputs()))
        print("Checked line targets after partial undo and an external edit to a clean document.")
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
        until(lambda: shown("git-diff") and not shown("terminal") and not shown("git-loading"))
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
        native_write_workflow(root, wire, window)
    except Exception:
        if window and window.process.poll() is None:
            screenshot("failure")
            for name in ("git-error", "git-path", "git-file-2", "git-diff"):
                print(name, shown(name))
        raise
    finally:
        if window:
            window.disconnect()
        if wire:
            wire.close()
        server.terminate()
        server.wait(timeout=8)


if __name__ == "__main__":
    main()
