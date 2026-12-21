#!/usr/bin/env python3
"""Exercise native extensions in a private workspace with a live terminal."""
import subprocess
import tempfile
from pathlib import Path

from smoke import AppProcess, BIN, Window, Wire, until


def pdf_fixture():
    """Two solid-color pages with different orientations, no external PDF tool."""
    objects = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Count 2 /Kids [3 0 R 5 0 R] >>",
    ]
    for angle, color in [(0, "0.12 0.30 0.85"), (90, "0.75 0.10 0.20")]:
        objects.append(f"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Rotate {angle} "
                       f"/Contents {len(objects) + 2} 0 R /Resources << >> >>")
        drawing = f"{color} rg 30 40 240 320 re f\n"
        objects.append(f"<< /Length {len(drawing)} >>\nstream\n{drawing}endstream")
    result = "%PDF-1.4\n"
    offsets = []
    for index, obj in enumerate(objects, 1):
        offsets.append(len(result))
        result += f"{index} 0 obj\n{obj}\nendobj\n"
    xref = len(result)
    result += f"xref\n0 {len(objects) + 1}\n0000000000 65535 f \n"
    result += "".join(f"{n:010} 00000 n \n" for n in offsets)
    result += f"trailer\n<< /Size {len(objects) + 1} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n"
    return result.encode("ascii")


def main():
    root = Path(tempfile.mkdtemp(prefix="tuty-extensions-", dir="/tmp"))
    print(f"Extension artifacts: {root}", flush=True)
    project = root / "Project"
    project.mkdir()
    source = project / "example.rs"
    source.write_text('fn main() {\n    println!("Hello, world!");\n}\n')
    (project / "README.md").write_text(
        "# Project\n\nAn **example** with a [source file](example.rs).\n\n"
        + "".join(f"## Section {n}\n\nBody of section {n}.\n\n" for n in range(1, 41))
    )
    (project / "pages.pdf").write_bytes(pdf_fixture())
    socket = root / "control.sock"
    server = AppProcess(socket)
    window = wire = None
    try:
        until(socket.exists)
        wire = Wire(socket)

        def layout(action, **arguments):
            return wire.request("layout", {"action": action, **arguments})["value"]

        def tree():
            return wire.request("tree", {"revision": None})["value"]

        def workspace():
            return tree()["tree"]["workspaces"][0]

        workspace_id = layout("create_workspace", root=str(project))["tree"]["active"]
        terminal = wire.request("launch", dict(
            workspace=workspace_id, placement={"placement": "tab"},
            name="Shell", program="/bin/sh", args=[],
        ))["value"]
        main_tab = workspace()["active_tab"]
        window = Window(root, None)
        command = window.command

        def shown(element):
            return command("find id:" + element)["elements"]

        def inputs():
            return command("find role:multilinetextinput within=project-editor")["elements"]

        def screenshot(name):
            command(f"screenshot {root / name}.png")

        until(lambda: shown("terminal"))
        # Another client can close a clean fullscreen tool even with the workspace GUI idle.
        command("key cmd-alt-g")
        until(lambda: shown("return-to-workspace"))
        git_surface = next(s["id"] for s in tree()["surfaces"]
                           if (s.get("extension") or {}).get("key") == "git")
        response = wire.request("close_terminals", {"confirmed": False, "target": {
            "workspace": workspace_id, "tab": None, "pane": git_surface,
            "bindings": [[git_surface, None]],
        }})
        assert response["result"] == "layout"
        until(lambda: any(element["focused"] and element["label"] == "Terminal ready"
                          for element in shown("terminal")))
        window.type("touch focused-after-external-close")
        until(lambda: (project / "focused-after-external-close").exists())
        (project / "focused-after-external-close").unlink()

        # Closing the visible tool must be offered independently of the hidden split.
        split = wire.request("launch", dict(
            workspace=workspace_id, placement={"placement": "right", "tab": main_tab},
            name="Background shell", program="/bin/sh", args=[],
        ))["value"]
        layout("focus", surface=terminal["surface"])
        until(lambda: shown("split-divider"))
        command("key cmd-p")
        until(lambda: shown("project-editor") and command("find role:textinput within=project-editor")["elements"])
        command("type delay=2 example.rs")
        until(lambda: shown("editor-match-0"))
        command("key enter")
        until(lambda: any(e["focused"] and "println!" in (e["value"] or "") for e in inputs()))
        editor = next(s["id"] for s in tree()["surfaces"] if s.get("extension"))
        assert editor in workspace()["fullscreen_tools"]
        for title in ("Close tab", "Close pane"):
            command("key cmd-shift-p")
            command("type delay=2 " + title)
            command("frame 3")
            choices = command("find role:listboxoption within=command-palette")["elements"]
            assert not any(row["label"].lower() == title.lower() for row in choices), choices
            command("key escape")
        sessions = {s["id"]: s for s in wire.request("list")["value"]}
        for launch in (terminal, split):
            session = launch["session"]
            assert sessions[session["id"]]["pid"] == session["pid"]
            assert sessions[session["id"]]["status"]["state"] == "running"
        layout("close", surface=split["surface"])
        screenshot("editor")
        previous = source.read_text()
        replacement = project / "external"
        replacement.write_text(previous.replace("Hello, world!", "Hello from disk!"))
        replacement.replace(source)
        until(lambda: any(e["focused"] and "Hello from disk!" in (e["value"] or "") for e in inputs()))
        assert not shown("editor-disk-issue")
        command("key cmd-down")
        command("type delay=2 // draft")
        command("key shift-left shift-left")
        original = source.read_text()
        assert "draft" not in original
        replacement.write_text(previous)
        replacement.replace(source)
        until(lambda: shown("editor-disk-issue"))
        assert any("draft" in (e["value"] or "") for e in inputs())
        command("key cmd-s")
        until(lambda: shown("editor-error"))
        assert source.read_text() == previous
        replacement.write_text(original)
        replacement.replace(source)
        until(lambda: not shown("editor-disk-issue"))
        print("Atomic replacement reloaded a clean editor and protected unsaved edits from a conflicting save.")

        def move(placement):
            layout("move", surface=editor, placement=placement)
            until(lambda: shown("project-editor") and
                  any(e["focused"] and "draft" in (e["value"] or "") for e in inputs()))

        move({"placement": "right", "tab": main_tab})
        until(lambda: shown("split-divider"))
        terminal_id = terminal["session"]["id"]

        def split_control(mode):
            wire.request("set_split", {"session": terminal_id, "mode": mode, "axis": None})

        def toggle_split_from_palette():
            command("key cmd-shift-p")
            until(lambda: command("find role:textinput within=command-palette")["elements"])
            command("type delay=2 Toggle split visibility")
            until(lambda: any("Toggle split visibility" in row["label"] for row in
                              command("find role:listboxoption within=command-palette")["elements"]))
            command("key enter")

        split_control("off")
        until(lambda: shown("project-editor") and not shown("split-divider"))
        for flags in ([], ["--force"]):
            result = subprocess.run([BIN / "tuty", "--socket", root / "control.sock", "session", "split", "close",
                                     "--target", terminal_id, *flags], capture_output=True, text=True, timeout=4)
            assert result.returncode and "expected a terminal" in result.stderr, result
            result = subprocess.run([BIN / "tuty", "--socket", root / "control.sock", "session", "close",
                                     "--target", terminal_id, *flags], capture_output=True, text=True, timeout=4)
            assert result.returncode and "expected a terminal" in result.stderr, result
        assert any(e["focused"] and "draft" in (e["value"] or "") for e in inputs())
        toggle_split_from_palette()
        until(lambda: shown("split-divider"))
        layout("focus", surface=terminal["surface"])
        split_control("off")
        until(lambda: not shown("split-divider") and not shown("project-editor"))
        toggle_split_from_palette()
        until(lambda: shown("split-divider") and shown("project-editor"))
        layout("focus", surface=editor)
        until(lambda: any(e["focused"] and "draft" in (e["value"] or "") for e in inputs()))
        screenshot("split")
        move({"placement": "left", "tab": main_tab})
        until(lambda: shown("project-editor")[0]["bounds"]["x"] < 300)
        move({"placement": "tab"})
        until(lambda: not shown("split-divider"))
        command(f"click id:fullscreen-tool-{editor}")
        until(lambda: shown("return-to-workspace") and editor in workspace()["fullscreen_tools"])
        second_project = root / "Second Project"
        second_project.mkdir()
        second_workspace = layout("create_workspace", root=str(second_project))["tree"]["active"]
        until(lambda: shown("terminal") and not shown("project-editor"))
        layout("activate_workspace", workspace=workspace_id)
        until(lambda: shown("return-to-workspace")
              and any(e["focused"] and "draft" in (e["value"] or "") for e in inputs()))
        second = next(item for item in tree()["tree"]["workspaces"] if item["id"] == second_workspace)
        for tab in second["tabs"]:
            layout("close_tab", workspace=second_workspace, tab=tab["id"])
        layout("close_workspace", workspace=second_workspace)
        command("type delay=2 g")
        command("key cmd-s")
        until(lambda: source.read_text() == original + "// drag")
        print("Moving a dirty editor preserved the selection and saved the expected bytes.")
        command("click id:return-to-workspace")
        until(lambda: shown("terminal") and not shown("switching-terminal"))
        window.type("echo ready > returned")
        until(lambda: (project / "returned").exists())
        assert next(s for s in tree()["surfaces"] if s["id"] == terminal["surface"])["session"] == terminal["session"]["id"]
        print("Original terminal received input after returning from fullscreen.")

        window.type(r"printf '\033[2J\033[Hexample.rs:2:5\n' > /dev/tty && touch link-ready")
        until(lambda: (project / "link-ready").exists())
        bounds = shown("terminal")[0]["bounds"]
        x, y = round(bounds["x"] + 38), round(bounds["y"] + 16)
        command("wait 150")  # Let the attached window consume the final PTY snapshot.
        command(f"click {x} {y} mods=cmd")
        until(lambda: shown("return-to-workspace") and any(e["focused"] for e in inputs()))
        command("type delay=2 /*jump*/")
        command("key cmd-s")
        until(lambda: source.read_text().splitlines()[1].startswith("    /*jump*/println!"))
        assert len([s for s in tree()["surfaces"] if s.get("extension")]) == 1
        print("Command-click navigated to the requested line and column in the existing editor.")

        def pick(query, *, text=False):
            command("key cmd-shift-f" if text else "key cmd-p")
            def fields():
                return command("find role:textinput within=project-editor")["elements"]

            until(lambda: any(element["focused"] for element in fields()))
            command("type delay=2 " + query)
            try:
                until(lambda: shown("editor-match-0"))
            except AssertionError as error:
                raise AssertionError((query, fields(), shown("editor-search-status"))) from error
            command("key enter")

        pick("An **example**", text=True)
        until(lambda: any(e["focused"] and "An **example**" in e["value"] for e in inputs()))
        command("key cmd-shift-m")
        until(lambda: command('find label:"Markdown preview"')["elements"])

        def scroll_preview(name):
            # Keep the pointer over the content in both frames.
            command("move 512 300")
            command("frame 3")
            screenshot(name)
            command("scroll 512 300 0 -18 line")
            command("frame 3")
            screenshot(name + "-scrolled")
            assert (root / f"{name}.png").read_bytes() != (
                root / f"{name}-scrolled.png"
            ).read_bytes(), f"{name} did not scroll"

        scroll_preview("markdown")
        command("key cmd-down")
        command("frame 3")
        screenshot("markdown-end")
        assert (root / "markdown-end.png").read_bytes() != (root / "markdown-scrolled.png").read_bytes()
        command("key pageup")
        command("frame 3")
        screenshot("markdown-page-up")
        assert (root / "markdown-page-up.png").read_bytes() != (root / "markdown-end.png").read_bytes()
        command("click id:markdown-toggle")
        until(lambda: inputs())
        pick("pages.pdf")
        until(lambda: any(e["label"] == "Page 1 of 2" for e in shown("pdf-page")))
        command("click id:pdf-next")
        until(lambda: any(e["label"] == "Page 2 of 2" for e in shown("pdf-page")))
        screenshot("pdf")
        command("click id:zoom-in")
        scroll_preview("pdf-zoom")
        (project / "picture.png").write_bytes((root / "editor.png").read_bytes())
        pick("picture.png")
        until(lambda: any(e["label"] == "picture.png" for e in shown("media-preview")))
        command("click id:zoom-in")
        command("wait 500")  # Let GPUI decode the PNG on its background executor.
        scroll_preview("image")
        command("key cmd-w")
        until(lambda: shown("pdf-page"))
        command("key cmd-w")
        until(lambda: any("An **example**" in e["value"] for e in inputs()))
        print("Search, preview scrolling and closing individual files with Command-W passed.")
        command("key cmd-down")
        command("type delay=2 retained draft")
        until(lambda: any("retained draft" in e["value"] for e in inputs()))
        # Another GUI can close the same view without knowing about this window's edits.
        closed = wire.request("close_terminals", {"confirmed": False, "target": {
            "workspace": workspace_id, "tab": None,
            "pane": editor, "bindings": [[editor, None]],
        }})
        assert closed["result"] == "layout"
        until(lambda: shown("recover-view"))
        command("click id:inspect-view")
        until(lambda: shown("review-view") and any("retained draft" in e["value"] for e in inputs()))
        screenshot("draft")
        command("key escape")
        until(lambda: not shown("review-view") and shown("recover-view"))
        command("click id:recover-view")
        until(lambda: any(e["focused"] and "retained draft" in e["value"] for e in inputs()))
        assert not shown("recover-view")
        assert editor not in [s["id"] for s in tree()["surfaces"]]
        command("key cmd-s")
        until(lambda: (project / "README.md").read_text().endswith("retained draft"))
        print("External close retained the unsaved document and reopened it under a new surface ID.")

        for directory in ("a", "b"):
            (project / directory).mkdir()
            (project / directory / "note.rs").write_text(f"// note from {directory}\n")
        command("click id:return-to-workspace")
        until(lambda: shown("terminal") and not shown("switching-terminal"))
        window.type(r"cd a && printf '\033[2J\033[Hnote.rs:1:1\n' > /dev/tty && touch written")
        until(lambda: (project / "a/written").exists())
        window.type("cd ../b")
        until(lambda: any(s["id"] == terminal["surface"] and s["directory"].endswith("/b")
                          for s in tree()["surfaces"]))
        command(f"click {x} {y} mods=cmd")
        until(lambda: any("note from" in e["value"] for e in inputs()))
        assert any("note from a" in e["value"] for e in inputs()), inputs()
        print("Command-click kept the original output directory after a later cd.")

        for n, expected in enumerate([b"same\nlast\n", b"same\r\nlast\n"]):
            duplicate = project / f"duplicate-{n}.txt"
            duplicate.write_bytes(b"same\r\nsame\nlast\n")
            pick(duplicate.name)
            until(lambda: any(e["focused"] and "same\nsame" in e["value"] for e in inputs()))
            command("key cmd-up" + " down" * n + " shift-down backspace")
            until(lambda: any(e["value"] == "same\nlast\n" for e in inputs()))
            command("key cmd-s")
            until(lambda: duplicate.read_bytes().count(b"same") == 1)
            assert duplicate.read_bytes() == expected, (n, duplicate.read_bytes())
        # The same normalized document can represent a different on-disk file.
        command("key cmd-z")
        until(lambda: any(e["value"] == "same\nsame\nlast\n" for e in inputs()))
        command("key cmd-up shift-down backspace")
        until(lambda: any(e["value"] == "same\nlast\n" for e in inputs()))
        command("key cmd-s")
        until(lambda: duplicate.read_bytes() == b"same\nlast\n")
        print("Deleting either of two identical lines preserved the other line's ending.")

        partial = project / "partial-undo.txt"
        partial.write_bytes(b"first\r\nsecond\nlast")
        pick(partial.name)
        until(lambda: any(e["focused"] and "first\nsecond" in e["value"] for e in inputs()))
        command("key cmd-down")
        command("type delay=2 !")
        command("key cmd-up shift-down backspace")
        until(lambda: any(e["value"] == "second\nlast!" for e in inputs()))
        command("key cmd-z")
        until(lambda: any(e["value"] == "first\nsecond\nlast!" for e in inputs()))
        command("key cmd-s")
        until(lambda: partial.read_bytes().endswith(b"!"))
        assert partial.read_bytes() == b"first\r\nsecond\nlast!", partial.read_bytes()
        command("key cmd-shift-z")
        until(lambda: any(e["value"] == "second\nlast!" for e in inputs()))
        command("key cmd-s")
        until(lambda: partial.read_bytes() == b"second\nlast!")
        command("key cmd-z cmd-s")
        until(lambda: partial.read_bytes() == b"first\r\nsecond\nlast!")
        print("Partial undo, redo and immediate save retained the exact line endings.")

        command("key cmd-alt-r")
        until(lambda: shown("editor-new-folder"))
        command("click id:editor-new-folder")
        until(lambda: command("find role:textinput")["elements"])
        command("type delay=2 TreeActions")
        command("key enter")
        until(lambda: (project / "TreeActions").is_dir())
        until(lambda: command('find label:"TreeActions"')["elements"])
        command('click label:"TreeActions" right')
        command('click label:"New File" within=popup-menu')
        until(lambda: command('find label:"Name"')["elements"])
        command("type delay=2 sample.txt")
        command("key enter")
        until(lambda: (project / "TreeActions/sample.txt").exists()
              and any(e["focused"] and e["label"] == "sample.txt" for e in inputs()))
        command("type delay=2 draft carried through rename")
        command('click label:"TreeActions" right')
        command('click label:"Rename"')
        until(lambda: command('find label:"Name"')["elements"])
        command("key cmd-a")
        command("type delay=2 Relocated")
        command("key enter")
        renamed = project / "Relocated/sample.txt"
        until(lambda: renamed.exists() and not (project / "TreeActions").exists())
        assert any("draft carried through rename" in e["value"] for e in inputs())
        command("key cmd-s")
        until(lambda: renamed.read_text() == "draft carried through rename")
        command('click label:"Relocated"')
        until(lambda: not command('find label:"sample.txt" within=editor-files')["elements"])
        command("key right")
        until(lambda: command('find label:"sample.txt" within=editor-files')["elements"])
        command("key right enter")
        until(lambda: any(e["focused"] and e["label"] == "sample.txt" for e in inputs()))
        divider = until(lambda: shown("editor-tree-divider"))[0]["bounds"]
        end = round(divider["x"] + 67)
        command(f'drag id:editor-tree-divider to {end} {round(divider["y"] + 90)} duration=250')
        until(lambda: shown("editor-tree-divider")[0]["bounds"]["x"] > divider["x"] + 30)
        command("click id:editor-collapse-all")
        command("key cmd-alt-r")
        until(lambda: command('find label:"sample.txt" within=editor-files')["elements"])
        subprocess.run(["git", "-C", project, "init", "-q"], check=True, timeout=5)
        command("key cmd-down")
        command("type delay=2 unsaved")
        until(lambda: any(e["value"].endswith("unsaved") for e in inputs()))
        command("key cmd-alt-shift-d")
        until(lambda: any(e["label"] == "Relocated/sample.txt" for e in shown("git-path"))
              and shown("git-editor-draft"))
        assert renamed.read_text() == "draft carried through rename"
        command("key cmd-alt-e")
        until(lambda: command('find label:"sample.txt" within=editor-files')["elements"])

        old = renamed.parent / "guard-old.txt"
        moved = old.with_name("guard-moved.txt")
        requested = old.with_name("guard-renamed.txt")
        old.write_text("original")
        until(lambda: command('find label:"guard-old.txt" within=editor-files')["elements"])
        command('click label:"guard-old.txt" within=editor-files right')
        command('click label:"Rename"')
        until(lambda: command('find label:"Name"')["elements"])
        old.rename(moved)
        old.write_text("replacement")
        command("key cmd-a")
        command("type delay=2 guard-renamed.txt")
        command("key enter")
        until(lambda: any("file or folder changed" in row["label"] for row in shown("editor-error")))
        assert moved.read_text() == "original" and old.read_text() == "replacement" and not requested.exists()

        markdown = renamed.parent / "rename-preview.md"
        markdown.write_text("# Markdown")
        until(lambda: command('find label:"rename-preview.md" within=editor-files')["elements"])
        command('click label:"rename-preview.md" within=editor-files')
        until(lambda: any(e["focused"] and e["label"] == "rename-preview.md" for e in inputs()))
        command("key cmd-down")
        command("type delay=2 draft-local")
        command("key cmd-shift-m")
        until(lambda: command('find label:"Markdown preview"')["elements"])
        command('click label:"rename-preview.md" within=editor-files right')
        command('click label:"Rename"')
        until(lambda: command('find label:"Name"')["elements"])
        command("key cmd-a")
        command("type delay=2 rename-preview.txt")
        command("key enter")
        until(lambda: any(e["focused"] and e["label"] == "rename-preview.txt"
                          and "draft-local" in e["value"] for e in inputs()))
        assert not shown("markdown-toggle")

        command('click label:"Relocated" right')
        command('click label:"Open in Terminal"')
        until(lambda: any(s.get("session") and s["directory"].endswith("/Relocated")
                          for s in tree()["surfaces"]))
        print("Created project entries, retained a renamed draft, resized and revealed the tree, and opened its directory in Tuty.")

        outer = root / "Badge repo"
        sub = outer / "nested project"
        sub.mkdir(parents=True)
        subprocess.run(["git", "-C", outer, "init", "-q"], check=True, timeout=5)
        (sub / "only-index.txt").write_text("unchanged worktree file")
        layout("create_workspace", root=str(sub))
        shell = until(lambda: next((s["id"] for s in tree()["surfaces"]
                                    if s.get("session") and Path(s["directory"]).resolve() == sub.resolve()), None))
        until(lambda: shown(f"pane-{shell}") and shown("terminal") and not shown("switching-terminal"))
        command("key cmd-alt-e")
        until(lambda: command('find label:"Git ??" within=editor-files')["elements"])
        subprocess.run(["git", "-C", outer, "add", "--", "nested project/only-index.txt"], check=True, timeout=5)
        until(lambda: command('find label:"Git A" within=editor-files')["elements"])
        print("Rejected a replaced rename source, kept a Markdown draft editable after rename, and refreshed a badge on an index-only change.")

        for directory in ("left", "right"):
            (sub / directory).mkdir()
            (sub / directory / "same.txt").write_text(f"{directory}\nsecond\n")
        def editing(value):
            return any(e["focused"] and (e["value"] or "").startswith(value) for e in inputs())

        def tab(label):
            return command(f'find label:"{label}" within=file-tabs')["elements"]

        pick("left/same.txt")
        until(lambda: editing("left"))
        command("key cmd-up down right right")
        until(lambda: shown("editor-position")[0]["label"] == "2:3")
        pick("right/same.txt")
        until(lambda: editing("right") and tab("same.txt · left") and tab("same.txt · right"))
        command("key cmd-alt-[")
        until(lambda: editing("left") and shown("editor-position")[0]["label"] == "2:3")
        command("key cmd-alt-]")
        until(lambda: editing("right"))
        command("key ctrl-alt-tab")
        until(lambda: shown("editor-document-switcher"))
        command("key enter")
        until(lambda: editing("left") and not shown("editor-document-switcher"))
        command("type delay=2 LEFT")
        command('click label:"same.txt · right" within=file-tabs')
        until(lambda: editing("right"))
        command("type delay=2 RIGHT")
        command("key cmd-alt-s")
        until(lambda: "LEFT" in (sub / "left/same.txt").read_text()
              and "RIGHT" in (sub / "right/same.txt").read_text())

        command('click label:"same.txt · right" within=file-tabs right')
        command('click label:"Pin Tab" within=popup-menu')
        until(lambda: tab("same.txt · right")[0]["bounds"]["x"] < tab("same.txt · left")[0]["bounds"]["x"])
        command('click label:"same.txt · right" within=file-tabs right')
        command('click label:"Unpin Tab" within=popup-menu')
        target = tab("same.txt · left")[0]["bounds"]
        command(f'drag label:"same.txt · right" within=file-tabs to '
                f'{round(target["x"] + target["width"] / 2)} '
                f'{round(target["y"] + target["height"] / 2)} duration=250')
        until(lambda: tab("same.txt · left")[0]["bounds"]["x"] < tab("same.txt · right")[0]["bounds"]["x"])
        command('click label:"same.txt · left" within=file-tabs right')
        command('click label:"Close to Right" within=popup-menu')
        until(lambda: not tab("same.txt · right"))
        command("key cmd-shift-t")
        until(lambda: editing("RIGHTright") and tab("same.txt · right"))
        command('click label:"same.txt · left" within=file-tabs')
        until(lambda: editing("left"))
        command("key cmd-w")
        until(lambda: editing("RIGHTright"))
        # Reopening from the file picker removes that tab from closed history.
        command("key cmd-w")
        until(lambda: not inputs())
        pick("right/same.txt")
        until(lambda: editing("RIGHTright"))
        command("key cmd-down")
        until(lambda: shown("editor-position")[0]["label"] == "3:1")
        command("key cmd-shift-t")
        until(lambda: editing("left") and tab("same.txt · right"))
        command('click label:"same.txt · right" within=file-tabs')
        until(lambda: editing("RIGHTright") and shown("editor-position")[0]["label"] == "3:1")

        command("key ctrl-alt-tab")
        until(lambda: shown("editor-document-switcher"))
        command("key up cmd-w")
        until(lambda: not tab("same.txt · right") and shown("editor-document-switcher"))
        command("key enter")
        until(lambda: editing("left") and not shown("editor-document-switcher"))
        command("type delay=2 retained keyboard focus")
        until(lambda: any("retained keyboard focus" in e["value"] for e in inputs()))
        command("key cmd-s")

        for index in range(10):
            filename = f"long-tab-{index}-exercise-horizontal-scroll.txt"
            (sub / filename).write_text(f"long document {index}")
            pick(filename)
            until(lambda: editing(f"long document {index}"))

        def active_tab_visible():
            viewport = shown("file-tabs")[0]["bounds"]
            row = tab(filename)[0]["bounds"]
            return viewport["x"] <= row["x"] and row["x"] + row["width"] <= viewport["x"] + viewport["width"]

        until(active_tab_visible)
        command(f'click label:"{filename}" within=file-tabs right')
        command('click label:"Pin Tab" within=popup-menu')
        until(lambda: active_tab_visible() and tab(filename)[0]["bounds"]["x"] < tab("same.txt")[0]["bounds"]["x"])
        assert editing("long document 9")
        # Exercise path resolution without assuming a case-insensitive volume.
        (sub / "earlier.txt").write_text("earlier closed tab\n")
        alias = sub / "alias.txt"
        alias.write_text("later closed tab\nsecond\n")
        pick("earlier.txt")
        until(lambda: editing("earlier closed tab"))
        pick("alias.txt")
        until(lambda: editing("later closed tab"))
        command('click label:"earlier.txt" within=file-tabs')
        command("key cmd-w")
        until(lambda: not tab("earlier.txt"))
        pick("alias.txt")
        until(lambda: editing("later closed tab"))
        command("key cmd-w")
        until(lambda: not tab("alias.txt"))
        alias.rename(sub / "renamed.txt")
        alias.symlink_to("renamed.txt")
        command("key cmd-shift-t")
        until(lambda: editing("later closed tab") and tab("renamed.txt"))
        command("key cmd-down")
        until(lambda: shown("editor-position")[0]["label"] == "3:1")
        command("key cmd-shift-t")
        until(lambda: editing("earlier closed tab"))
        command('click label:"renamed.txt" within=file-tabs')
        until(lambda: editing("later closed tab") and shown("editor-position")[0]["label"] == "3:1")
        print("Disambiguated duplicate tabs, restored navigation positions, switched recent tabs, saved both drafts, reordered and reopened a closed tab.")

        search_draft = sub / "search-live.rs"
        search_draft.write_text("disk only\n")
        (sub / "search-ignored.txt").write_text("seekneedle")
        with (sub / "search-oversized.rs").open("wb") as file:
            file.truncate(4 * 1024 * 1024 + 1)
        pick(search_draft.name)
        until(lambda: editing("disk only"))
        command("key cmd-a")
        command("type delay=1 " + "seekneedle SEEKNEEDLE seekneedlework")
        for _ in range(10):
            command("key enter")
            command("type delay=1 seekneedle")
        command("key cmd-shift-f")
        until(lambda: command('find label:"Search query"')["elements"])
        command("type delay=1 seekneedle")
        command('click label:"File filter"')
        command("type delay=1 *.rs")
        command('click label:"Whole Word"')
        command('click label:"Case Sensitive"')

        def search_row(location):
            return command(f'find label:"search-live.rs:{location}"')["elements"]

        def position():
            return shown("editor-position")[0]["label"]

        assert search_draft.read_text() == "disk only\n"
        command('click label:"Search query"')
        until(lambda: search_row("1:1"))
        assert not search_row("1:12") and not search_row("1:23")
        command("key " + "down " * 9 + "enter")
        until(lambda: editing("seekneedle") and position() == "10:1")
        command("key cmd-shift-f")
        until(lambda: search_row("10:1"))
        command("key down enter")
        until(lambda: editing("seekneedle") and position() == "11:1")
        command("key cmd-p")
        until(lambda: shown("editor-match-0"))
        assert "search-live.rs" == shown("editor-match-0")[0]["label"]
        command("key escape")
        command("key enter")
        command("key cmd-shift-f")
        until(lambda: search_row("11:1"))
        command("key enter")
        until(lambda: any("out of date" in row["label"] for row in shown("editor-search-status")))
        assert position() == "12:1"
        command('click label:"Refresh search"')
        until(lambda: search_row("2:1"))
        command("key escape")
        search_draft.unlink()
        until(lambda: shown("editor-disk-issue"))
        command("key cmd-p")
        until(lambda: shown("editor-match-0"))
        assert "search-live.rs" == shown("editor-match-0")[0]["label"]
        command("key enter")
        until(lambda: any(e["focused"] and "seekneedle" in e["value"] for e in inputs()))
        print("Project search reused its query and selected row, matched the unsaved draft, filtered paths and prioritized the recent file.")

        status_dir = sub / "Status"
        status_dir.mkdir()
        (status_dir / "lines.txt").write_bytes("zero\r\n界😀\nlast\r\n".encode())
        pick("Status/lines.txt")
        until(lambda: editing("zero") and shown("editor-endings")[0]["label"] == "Mixed")
        command("click id:editor-position")
        until(lambda: command('find label:"Line or line:column"')["elements"])
        command("type delay=2 0")
        command("key enter")
        until(lambda: shown("editor-go-to-error"))
        command("key cmd-a")
        command("type delay=2 2:2")
        command("key enter")
        until(lambda: editing("zero") and position() == "2:2")
        command("key cmd-a")
        until(lambda: any(row["label"] == "13 chars · 3 lines" for row in shown("editor-selection")))
        command("key cmd-up")
        command("click id:editor-collapse-all")
        until(lambda: not command('find label:"lines.txt" within=editor-files')["elements"])
        command("click id:editor-path")
        until(lambda: command('find label:"lines.txt" within=editor-files')["elements"])
        command("key ctrl-g")
        until(lambda: command('find label:"Line or line:column"')["elements"])
        command("type delay=2 3")
        command("key enter")
        until(lambda: editing("zero") and position() == "3:1")

        (status_dir / "windows.txt").write_bytes(b"first\r\nsecond\r\n")
        (status_dir / "unix.txt").write_bytes(b"first\nsecond\n")
        for filename, ending in (("windows.txt", "CRLF"), ("unix.txt", "LF")):
            pick(filename)
            until(lambda: any(row["focused"] and row["label"] == filename for row in inputs())
                  and shown("editor-endings")[0]["label"] == ending)

        (sub / "not-text.txt").write_bytes(b"\xfe\xff")
        pick("not-text.txt")
        until(lambda: shown("editor-copy-error") and shown("editor-error"))
        assert not shown("editor-loading")
        print("Editor status showed line endings and Unicode selection counts, revealed the file, navigated to line and column and exposed a copyable error.")


    except Exception:
        if window and window.process.poll() is None:
            screenshot("failure")
            print("Editor input state", inputs(), flush=True)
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
