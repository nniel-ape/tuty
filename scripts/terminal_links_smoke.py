#!/usr/bin/env python3
"""Exercise Command-click through an isolated PTY and hidden debug driver."""
import json
from pathlib import Path
import shlex
import subprocess
import tempfile
from urllib.parse import quote

from interaction_smoke import UI
from smoke import AppProcess, BIN, Window, Wire, until


def main():
    root = Path(tempfile.mkdtemp(prefix="tuty-links-", dir="/tmp"))
    print("Link artifacts", root, flush=True)
    project = root / "Project"
    project.mkdir()
    notes = project / "notes.markdown"
    original = "# Project notes\nSecond line\n"
    notes.write_text(original)
    page = project / "a #b.HTM"
    page.write_text("<h1 id='intro'>Fixture</h1>")
    plain = project / "page.html"
    plain.write_text("<p id='section'>Fixture</p>")
    reports = project / "reports"
    reports.mkdir()
    wrapped = reports / "rendered report.html"
    wrapped.write_text("<p id='intro'>Wrapped fixture</p>")
    wrapped_notes = reports / "report notes.markdown"
    wrapped_notes.write_text("# Report notes\nSecond line\n")
    socket = root / "control.sock"
    server = AppProcess(socket)
    wire = window = None
    try:
        wire = Wire(socket)
        workspace = wire.request("layout", {
            "action": "create_workspace", "root": str(project),
        })["value"]["tree"]["active"]
        terminal = wire.request("launch", dict(
            workspace=workspace, placement={"placement": "tab"},
            name="Links", program="/bin/sh", args=[],
        ))["value"]
        session = terminal["session"]["id"]
        cli = [BIN / "tuty", "--socket", socket, "tree", "--json"]
        assert any(s["session"] == session for s in
                   json.loads(subprocess.check_output(cli, timeout=5))["surfaces"])
        window = Window(root, None)
        command = window.command

        def shown(element):
            return command("find id:" + element)["elements"]

        def preview():
            return command('find label:"Markdown preview"')["elements"]

        def editing(text):
            return any(e["focused"] and text in (e["value"] or "") for e in
                       command("find role:multilinetextinput within=project-editor")["elements"])

        def shot(name):
            command("wait 350")  # Let the fullscreen transition finish.
            command("frame 3")
            command(f"screenshot {root / name}.png")

        def click(name, target, osc=False, row=0, hover=False):
            if shown("return-to-workspace"):
                command("click id:return-to-workspace")
            until(lambda: shown("terminal") and not shown("switching-terminal"))
            text = f"\033]8;;{target}\007Open link\033]8;;\007" if osc else target
            (project / "fixture").write_text(f"\033[2J\033[H{text}\r\nready-{name}\r\n")
            marker = project / ("ready-" + name)
            window.type("cat fixture && stty size > " + marker.name)
            dimensions = until(lambda: marker.read_text().split() if marker.exists() else None)
            command("wait 150")
            bounds = shown("terminal")[0]["bounds"]
            x = bounds["x"] + 38
            cell_height = (bounds["height"] - 16) / int(dimensions[0])
            y = bounds["y"] + 16 + row * cell_height
            position = f"{round(x)} {round(y)}"
            if hover:
                shot("wrapped-before-hover")
                command(f"down {position} middle mods=cmd")
                shot("wrapped-hover")
                command(f"up {position} middle")
            command(f"click {position} mods=cmd")

        for name, target, expected, osc in [
            ("fragment", "page.html#section", plain.resolve().as_uri() + "#section", False),
            ("query", "page.html?q=one&v=2#section", plain.resolve().as_uri() + "?q=one&v=2#section", False),
            ("osc", page.resolve().as_uri() + "?q=два слова#intro",
             page.resolve().as_uri() + "?q=" + quote("два слова") + "#intro", True),
        ]:
            click(name, target, osc)
            until(lambda: any(e["label"] == expected for e in shown("workspace-status")))
            assert not shown("project-editor")
            print(name, expected, flush=True)
            shot(name)

        for row in (0, 1):
            suffix = f"?mode=row{row}#intro"
            target = f"• \033[1mreports/\033[0m\r\n  \033[1mrendered report.html{suffix}\033[0m"
            click(f"wrapped-{row}", target, row=row, hover=row == 1)
            expected = wrapped.resolve().as_uri() + suffix
            until(lambda: any(e["label"] == expected for e in shown("workspace-status")))
            assert not shown("project-editor")
            print(f"Wrapped fragment {row}", expected, flush=True)

        nested_report = reports / "output" / "browser" / "terminal-links" / "wrapped-report.html"
        nested_report.parent.mkdir(parents=True)
        nested_report.write_text("<p id='intro'>Unstyled wrapped fixture</p>")
        click(
            "unstyled-multiline",
            "• The HTML report is available at ./reports/\r\n"
            "  output/browser/terminal-links/\r\n"
            "  wrapped-report.html?mode=all#intro as\r\n"
            "  requested.",
            row=2,
        )
        expected = nested_report.resolve().as_uri() + "?mode=all#intro"
        until(lambda: any(e["label"] == expected for e in shown("workspace-status")))
        click(
            "unstyled-two-fragments",
            "• ./reports/output/browser/\r\n"
            "  terminal-links/wrapped-report.html?mode=two#intro as",
            row=1,
        )
        expected = nested_report.resolve().as_uri() + "?mode=two#intro"
        until(lambda: any(e["label"] == expected for e in shown("workspace-status")))
        click("independent-html", "• A short directory reports/\r\n  page.html?q=separate is independent", row=1)
        expected = plain.resolve().as_uri() + "?q=separate"
        until(lambda: any(e["label"] == expected for e in shown("workspace-status")))
        print("Unstyled two- and three-fragment paths and independent HTML links passed.", flush=True)

        def wrapped_markdown(suffix):
            return f"• \033[1mreports/\033[0m\r\n  \033[1mreport notes.markdown{suffix}\033[0m"

        click("wrapped-preview", wrapped_markdown("#report-notes"), row=1)
        until(preview)
        shot("wrapped-preview")
        click("wrapped-source", wrapped_markdown(":2:3"))
        until(lambda: editing("Second line") and not preview())
        command("type delay=2 Jump")
        until(lambda: editing("SeJumpcond line"))
        assert wrapped_notes.read_text() == "# Report notes\nSecond line\n"
        shot("wrapped-source")
        print("Wrapped Markdown preview and source column passed.", flush=True)

        click("preview", "notes.markdown#project-notes")
        until(preview)
        shot("preview")
        command("key cmd-shift-m")
        until(lambda: editing("Second line"))
        command("key cmd-down")
        command("type delay=2 retained draft")
        until(lambda: editing("retained draft"))
        click("dirty", notes.resolve().as_uri() + "#project-notes", True)
        until(preview)
        shot("dirty-preview")
        click("source", "notes.markdown:2:1")
        until(lambda: editing("retained draft") and not preview())
        command("type delay=2 Jump")
        until(lambda: editing("JumpSecond line"))
        assert notes.read_text() == original
        shot("source")
        click("html-source", page.resolve().as_uri() + "#L1", True)
        until(lambda: editing("Fixture"))
        shot("html-source")
        print("Dirty preview, source position and OSC HTML source passed.")
    finally:
        if window:
            window.disconnect()
        if wire:
            wire.close()
        server.terminate()


def layout_previews():
    root = Path(tempfile.mkdtemp(prefix="tuty-layout-links-", dir="/tmp"))
    print("Layout link artifacts", root, flush=True)
    control = root / "control.sock"
    with (root / "gui.log").open("a") as log:
        server = AppProcess(control, stdout=log, stderr=subprocess.STDOUT)
    wire = ui = None
    try:
        wire = Wire(control)

        def tree():
            return wire.request("tree", {"revision": None})["value"]["tree"]

        def project(name, tabs):
            folder = root / name
            folder.mkdir()
            (folder / "notes.markdown").write_text(f"# {name} notes\nSecond line\n")
            workspace = wire.request("layout", {
                "action": "create_workspace", "root": str(folder),
            })["value"]["tree"]["active"]
            terminals = [wire.request("launch", dict(
                workspace=workspace, placement={"placement": "tab"},
                name=tab, program="/bin/sh", args=[],
            ))["value"] for tab in tabs]
            return workspace, terminals

        orchard, (first, second) = project("Orchard", ("First", "Second"))
        juniper, (third,) = project("Juniper", ("Third",))
        left, lower, right = (term["surface"] for term in (first, second, third))

        def sessions():
            return {entry["id"]: entry["pid"] for entry in wire.request("list")["value"]}

        def confirmed_sessions():
            processes = sessions()
            return processes if len(processes) == 3 and all(processes.values()) else None

        original_sessions = until(confirmed_sessions)
        ui = UI(root, None)
        until(lambda: ui.ready(right))

        def select(surface):
            until(lambda: ui.by_id("layout-option-" + surface))
            ui.click("layout-option-" + surface)
            until(lambda: ui.ready(surface))

        def link(surface, target="notes.markdown"):
            until(lambda: ui.ready(surface))
            fixture = root / ("link-" + surface)
            fixture.write_text(f"\033[2J\033[H{target}\r\n")
            marker = root / ("ready-" + surface)
            marker.unlink(missing_ok=True)
            ui.type(f"cat {shlex.quote(str(fixture))} && touch {shlex.quote(str(marker))}")
            until(marker.exists)
            ui.command("wait 150")

        def click(surface):
            bounds = until(lambda: ui.find("id:terminal within=pane-" + surface))[0]["bounds"]
            ui.command(f"click {round(bounds['x'] + 38)} {round(bounds['y'] + 16)} mods=cmd")

        def preview(workspace, screenshot):
            until(lambda: ui.find('label:"Markdown preview"'))
            assert tree()["active"] == workspace
            assert not ui.by_id("terminal")
            ui.command("wait 350")  # Let the fullscreen transition finish.
            ui.shot(screenshot)

        def editing(text):
            return any(e["focused"] and text in (e["value"] or "") for e in
                       ui.find("role:multilinetextinput within=project-editor"))

        def return_to_layout(terminal, label, switcher=True):
            if switcher:
                ui.command("key ctrl-tab")
                until(lambda: any(e["selected"] for e in ui.by_id("switch-layout-0")))
                ui.command("up 8 8 mods=control")
            else:
                ui.click("layout-0")
            ui.check_input(terminal["surface"], terminal["session"]["id"], label)
            assert len(ui.by_id("terminal")) == 3

        ui.click("new-tab")
        ui.choose("New Layout")
        until(lambda: ui.by_id("rename-field"))
        ui.command("type Links")
        ui.command("key enter")
        ui.click("layout-first")
        select(left)
        link(left)
        ui.click("layout-add-" + left)
        ui.choose("Add Below")
        select(lower)
        ui.click("layout-add-" + left)
        ui.choose("Add Right")
        select(right)

        assert tree()["active"] == juniper and not ui.ready(left)
        ui.shot("different-workspace-before")
        click(left)
        preview(orchard, "different-workspace-preview")
        ui.command("key cmd-shift-m")
        until(lambda: editing("Orchard notes"))
        ui.command("key cmd-down")
        ui.command("type delay=2 retained draft")
        until(lambda: editing("retained draft"))
        return_to_layout(third, "ctrl-tab-session")
        ui.shot("returned-layout")

        ui.click("pane-" + lower)
        until(lambda: ui.ready(lower))
        assert not ui.ready(left)
        click(left)
        preview(orchard, "same-workspace-preview")
        ui.command("key cmd-shift-m")
        until(lambda: editing("retained draft"))
        ui.click("return-to-workspace")
        until(lambda: ui.ready(lower))
        return_to_layout(second, "sidebar-session", switcher=False)

        link(lower)
        click(lower)
        preview(orchard, "focused-preview")
        return_to_layout(second, "focused-session")
        link(lower, "notes.markdown#L2")
        click(lower)
        until(lambda: editing("retained draft") and not ui.find('label:"Markdown preview"'))
        ui.command("type delay=2 Jump")
        until(lambda: editing("JumpSecond line"))
        assert (root / "Orchard" / "notes.markdown").read_text() == "# Orchard notes\nSecond line\n"
        ui.shot("line-source")

        return_to_layout(second, "source-session")
        page = root / "Orchard" / "page.html"
        page.write_text("<h1 id='intro'>Fixture</h1>")
        link(lower, "page.html#intro")
        ui.click("pane-" + right)
        until(lambda: ui.ready(right))
        click(lower)
        expected = page.resolve().as_uri() + "#intro"
        until(lambda: any(e["label"] == expected for e in ui.by_id("workspace-status")))
        assert ui.ready(right) and not ui.by_id("project-editor")
        ui.shot("html-fragment")
        assert sessions() == original_sessions
        print("Focused and inactive Layout links, dirty preview, source line and session return passed.")
    except Exception:
        if ui and ui.process.poll() is None:
            ui.shot("failed")
        raise
    finally:
        if ui:
            ui.disconnect()
        if wire:
            wire.close()
        server.terminate()


if __name__ == "__main__":
    main()
    layout_previews()
