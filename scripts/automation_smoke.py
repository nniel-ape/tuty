#!/usr/bin/env python3
"""Exercise the CLI and control events with the GUI closed."""
import json
import os
from pathlib import Path
import shlex
import signal
import socket as unix_socket
import struct
import subprocess
import sys
import tempfile

from smoke import AppProcess, BIN, Wire, until


def check_stalled_request(root, target, args, expected_operation):
    path = root / "slow.sock"
    try:
        with unix_socket.socket(unix_socket.AF_UNIX) as listener:
            listener.bind(str(path))
            listener.listen()
            listener.settimeout(4)
            with subprocess.Popen([BIN / "tuty", "--socket", path, *args, "--id" if args[0] == "session" else "--as",
                                   target, "--timeout", "1"], stdout=subprocess.PIPE,
                                  stderr=subprocess.PIPE) as process:
                connection, _ = listener.accept()
                with connection, connection.makefile("rb") as stream:
                    connection.settimeout(3)

                    def request():
                        size = struct.unpack("!I", stream.read(4))[0]
                        return json.loads(stream.read(size))

                    hello = request()
                    assert hello["operation"] == "hello", hello
                    reply = json.dumps({"result": "hello", "value": {
                        "version": hello["arguments"]["version"],
                        "server": "00000000-0000-0000-0000-000000000001"
                    }}).encode()
                    connection.sendall(struct.pack("!I", len(reply)) + reply)
                    incoming = request()
                    assert incoming["operation"] == expected_operation, incoming
                    output, error = process.communicate(timeout=3)
                    assert process.returncode == 124, (args, process.returncode, output, error)
    finally:
        path.unlink(missing_ok=True)


def check_listener_ipc_stop(root, target):
    path = root / "listen-stop.sock"
    message = {"id": "00000000-0000-0000-0000-000000000002", "from": None,
               "to": target, "body": "Adapter handoff before an uncertain acknowledgement"}
    exchanges = [
        ("claim_mailbox", {"result": "ok"}),
        ("read_messages", {"result": "messages", "value": {"messages": [message], "remaining": 0}}),
        ("acknowledge_messages", None),
    ]
    for stop_at, _ in exchanges:
        try:
            with unix_socket.socket(unix_socket.AF_UNIX) as server:
                server.bind(str(path))
                server.listen()
                server.settimeout(4)
                with subprocess.Popen([BIN / "tuty", "--socket", path, "msg", "listen", "--as", target,
                                       "--", "/bin/cat"], stderr=subprocess.PIPE) as process:
                    connection, _ = server.accept()
                    with connection, connection.makefile("rb") as stream:
                        connection.settimeout(3)

                        def request():
                            size = struct.unpack("!I", stream.read(4))[0]
                            return json.loads(stream.read(size))

                        def reply(frame):
                            data = json.dumps(frame).encode()
                            connection.sendall(struct.pack("!I", len(data)) + data)

                        try:
                            hello = request()
                            assert hello["operation"] == "hello", hello
                            reply({"result": "hello", "value": {"version": hello["arguments"]["version"],
                                                                 "server": message["id"]}})
                            for operation, response in exchanges:
                                incoming = request()
                                assert incoming["operation"] == operation, incoming
                                if operation == stop_at:
                                    break
                                reply(response)
                            if stop_at == "acknowledge_messages":
                                assert incoming["arguments"] == {"id": target, "messages": [message["id"]]}
                            process.terminate()
                            _, error = process.communicate(timeout=1.5)
                            assert process.returncode == 0, (stop_at, error)
                            assert not stream.read(1), stop_at
                        finally:
                            if process.poll() is None:
                                process.kill()
                                process.communicate(timeout=5)
        finally:
            path.unlink(missing_ok=True)


def check_listener_reconnect(root, target):
    path = root / "reconnect.sock"
    received = root / "accepted.jsonl"
    message = {"id": "00000000-0000-0000-0000-000000000003", "from": None,
               "to": target, "body": "Deliver exactly once in this listener"}
    command = [BIN / "tuty", "--socket", path, "msg", "listen", "--once", "--as", target,
               "--", "/bin/sh", "-c", 'cat >> "$1"', "adapter", received]

    def exchange(server, instance, stop):
        connection, _ = server.accept()
        with connection, connection.makefile("rb") as stream:
            connection.settimeout(3)

            def request(operation):
                size = struct.unpack("!I", stream.read(4))[0]
                frame = json.loads(stream.read(size))
                assert frame["operation"] == operation, frame
                return frame["arguments"]

            def reply(result, **fields):
                data = json.dumps(dict(result=result, **fields)).encode()
                connection.sendall(struct.pack("!I", len(data)) + data)

            version = request("hello")["version"]
            if stop == "hello":
                process.terminate()
                assert process.wait(timeout=1.5) == 0
                return
            reply("hello", value={"version": version, "server": instance})
            assert request("claim_mailbox") == {"id": target}
            reply("ok")
            assert request("read_messages") == {"id": target, "acknowledge": False}
            if stop == "read":
                return
            reply("messages", value={"messages": [] if stop == "idle" else [message], "remaining": 0})
            if stop == "idle":
                return
            assert request("acknowledge_messages") == {"id": target, "messages": [message["id"]]}
            if stop == "finish":
                reply("acknowledged_messages", value=[message["id"]])

    try:
        with unix_socket.socket(unix_socket.AF_UNIX) as server:
            server.bind(str(path))
            server.listen()
            server.settimeout(6)
            for scenario in ("finish", "hello", "offline"):
                with subprocess.Popen(command, stderr=subprocess.PIPE) as process:
                    try:
                        exchange(server, target, "idle")
                        if scenario == "finish":
                            exchange(server, target, "read")
                            exchange(server, message["id"], "ack")
                            exchange(server, message["id"], "finish")
                        elif scenario == "hello":
                            exchange(server, target, "hello")
                        else:
                            path.unlink()
                            # Stay offline through the full backoff ramp.
                            try:
                                process.wait(timeout=3.5)
                            except subprocess.TimeoutExpired:
                                process.terminate()
                            else:
                                raise AssertionError("listener exited while offline")
                        _, error = process.communicate(timeout=1.5)
                        assert process.returncode == 0 and not error, (scenario, error)
                    finally:
                        if process.poll() is None:
                            process.kill()
                            process.wait(timeout=3)
            assert [json.loads(line) for line in received.read_text().splitlines()] == [message]
    finally:
        path.unlink(missing_ok=True)


def check_live_directory(root, socket, workspace, cli):
    old, new = root / "old-cwd", root / "new-cwd"
    old.mkdir()
    new.mkdir()
    ready, finish = root / "changed-cwd", root / "finish-cwd"
    base = cli("session", "new", "--workspace", workspace, "--name", "Source tab", json_result=True)
    base_id = base["session"]["id"]
    layout = cli("tree", json_result=True)["tree"]
    source_tab = next(tab for project in layout["workspaces"] for tab in project["tabs"]
                      if tab["left"] == base["surface"])
    child = (
        "import os, sys, time; from pathlib import Path; "
        "old, new, ready, finish = map(Path, sys.argv[1:]); "
        "os.chdir(new); old.rmdir(); print('\\x1b[17G', end='', flush=True); ready.touch(); "
        "exec('while not finish.exists(): time.sleep(0.01)')"
    )
    launch = cli("session", "new", "--workspace", workspace, "--cwd", str(old), "--",
                 "/usr/bin/python3", "-c", child, str(old), str(new), str(ready), str(finish), json_result=True)
    id = launch["session"]["id"]
    until(ready.exists)
    cli("terminal", "move", "right", "--surface", launch["surface"], "--tab", source_tab["id"])
    cli("session", "focus", "right", "--target", base_id)
    cli("session", "context", "Only the source has context", "--target", base_id)
    wire = Wire(socket)
    try:
        assert Path(wire.request("session_directory", {"id": id})["value"]).samefile(new)
        cursor = ("surface", "cursor", "--target", launch["surface"])
        until(lambda: cli(*cursor) == "16")
        clone = cli("session", "duplicate", "--target", base_id, json_result=True)
        assert Path(clone["session"]["cwd"]).samefile(new)
        assert clone["session"]["id"] not in (id, base_id)
        assert clone["session"]["pid"] != launch["session"]["pid"]
        clone_id = clone["session"]["id"]
        cli("session", "type",
            r"""printf 'DUPLICATE_%s=%s,%s,%s\n' PROBE "$options[interactive]" "$options[login]" "${TUTY_DUPLICATE_PROFILE:-absent}" """,
            "--id", clone_id, "--enter")
        observed = until(lambda: next((line for line in cli("session", "text", clone_id).splitlines()
                                       if line.startswith("DUPLICATE_PROBE=")), None))
        assert observed == "DUPLICATE_PROBE=on,on,loaded", observed
        layout = cli("tree", json_result=True)["tree"]
        project = next(project for project in layout["workspaces"] if project["id"] == workspace)
        index = next(i for i, tab in enumerate(project["tabs"]) if tab["id"] == source_tab["id"])
        copied_tab = project["tabs"][index + 1]
        assert copied_tab["left"] == clone["surface"] and copied_tab["right"] is None
        assert "context" not in copied_tab and copied_tab["automatic_title"]
        assert project["active_tab"] == copied_tab["id"]
        finish.touch()
        assert cli("session", "wait", "--id", id, "--exit", "--timeout", "2") == "0"
        until(lambda: Path(wire.request("session_directory", {"id": id})["value"]).samefile(new))
        assert cli(*cursor) == "16"
    finally:
        finish.touch()
        wire.close()


def check_split_close(workspace, cli):
    base = cli("session", "new", "--workspace", workspace, "--name", "Split close", json_result=True)
    id = base["session"]["id"]
    peer = cli("session", "split", "visibility", "on", "--target", id, "--axis", "horizontal",
               json_result=True)
    peer_id = peer["session"]["id"]
    cli("session", "type", r"printf 'BUSY%s\r\n\033[17G' _SPLIT; sleep 60", "--id", peer_id, "--enter")
    until(lambda: "BUSY_SPLIT" in cli("session", "text", peer_id))
    cli("session", "focus", "left", "--target", id)
    hidden = cli("session", "split", "visibility", "off", "--target", id, json_result=True)
    assert any(tab["split_hidden"] and tab["split_axis"] == "horizontal" and tab["right"] == peer["surface"]
               for project in hidden["tree"]["workspaces"] for tab in project["tabs"])
    cursor = {"id": peer["surface"], "cursor": {"column": 16}}
    assert cli("surface", "cursor", "--target", peer["surface"], json_result=True) == cursor
    assert cli("surface", "cursor", "--target", id, "--pane-id", peer["surface"], json_result=True) == cursor
    assert cli("surface", "cursor", json_result=True)["id"] == base["surface"]
    assert "unknown pane ID in target tab" in cli(
        "surface", "cursor", "--target", id, "--pane-id", workspace, expect_error=True)
    assert cli("tree", json_result=True)["tree"] == hidden["tree"]
    assert "split pane is busy" in cli("session", "split", "close", "--target", id, expect_error=True)
    closed = cli("session", "split", "close", "--target", id, "--force", json_result=True)
    assert any(surface["session"] == id for surface in closed["surfaces"])
    assert not any(surface["session"] == peer_id for surface in closed["surfaces"])
    assert "Exited" in cli("session", "type", "STALE", "--id", peer_id, expect_error=True)
    assert "unknown surface" in cli("surface", "cursor", "--target", peer["surface"], expect_error=True)
    original_tab = next(tab for project in closed["tree"]["workspaces"] for tab in project["tabs"]
                        if tab["left"] == base["surface"])
    new_split = cli("split", "right", "--workspace", workspace, "--tab", original_tab["id"], json_result=True)
    layout = cli("tree", json_result=True)
    reopened = next(tab for project in layout["tree"]["workspaces"] for tab in project["tabs"]
                    if tab["id"] == original_tab["id"])
    assert reopened["right"] == new_split["surface"] and reopened["split_axis"] == "vertical", reopened


def check_tab_navigation(root, workspace, cli):
    project = root / "Navigation destination"
    project.mkdir()
    destination = cli("workspace", "new", str(project), json_result=True)
    anchor = cli("session", "new", "--workspace", destination, "--name", "Anchor", json_result=True)
    primary = cli("session", "new", "--workspace", workspace, "--name", "Moving split", json_result=True)
    primary_id = primary["session"]["id"]
    secondary = cli("session", "split", "visibility", "on", "--target", primary_id,
                    "--axis", "horizontal", json_result=True)
    secondary_id = secondary["session"]["id"]
    third = cli("session", "new", "--workspace", workspace, "--name", "Moving separately", json_result=True)
    third_id = third["session"]["id"]
    cli("session", "select", "--target", primary_id)
    cli("session", "resize", "--split-ratio", "0.61", "--target", primary_id)
    hidden = cli("session", "split", "visibility", "off", "--target", primary_id, json_result=True)
    before = next(tab for project in hidden["tree"]["workspaces"] for tab in project["tabs"]
                  if tab["left"] == primary["surface"])
    cli("msg", "send", "--peer", "--as", primary_id, "Mail moved with the tab")
    move = cli("session", "move", "--before", anchor["session"]["id"], "--target", primary_id,
               "--target", secondary_id, "--target", third_id, json_result=True)
    projects = move["tree"]["workspaces"]
    target = next(project for project in projects if project["id"] == destination)
    assert move["tree"]["active"] == destination and target["active_tab"] == before["id"]
    assert [tab["left"] for tab in target["tabs"]] == [primary["surface"], third["surface"], anchor["surface"]]
    assert target["tabs"][0] == before
    assert cli("msg", "read", "--as", secondary_id, json_result=True)["messages"][0]["body"] == "Mail moved with the tab"
    current = {item["id"]: item for item in cli("session", "list", json_result=True)}
    assert all(current[launch["session"]["id"]]["pid"] == launch["session"]["pid"]
               for launch in (primary, secondary, third))
    cursor = cli("events", "--once", json_result=True)["cursor"]
    cli("session", "status", "--id", primary_id, "Moved project status")
    activity = cli("events", "--once", "--after", str(cursor), "--kind", "status", json_result=True)["events"]
    assert len(activity) == 1 and activity[0]["workspace"] == destination, activity

    reordered = cli("session", "move", "--to", "bottom", "--target", third_id, json_result=True)
    target = next(project for project in reordered["tree"]["workspaces"] if project["id"] == destination)
    assert target["tabs"][-1]["left"] == third["surface"] and target["active_tab"] == before["id"]
    anchor_id = anchor["session"]["id"]
    assert cli("session", "go", "--to", "next", json_result=True) == anchor_id
    assert cli("session", "go", "--to", "prev", json_result=True) == secondary_id
    last = cli("session", "go", "--to", "last", json_result=True)
    assert last == third_id
    cli("session", "select", "--target", last)
    first_focus = projects[0]["tabs"][0]["focus"]
    first = next(surface["session"] for surface in move["surfaces"] if surface["id"] == first_focus)
    assert cli("session", "go", "--to", "1", json_result=True) == first
    assert "no item at position" in cli("session", "go", "--to", "999", expect_error=True)
    assert cli("workspace", "go", "--to", "next", json_result=True) == destination
    cli("workspace", "select", workspace)
    before = cli("tree", json_result=True)
    assert "cannot be used with" in cli(
        "session", "new", "--workspace", workspace, "--after", primary_id, expect_error=True)
    assert "session has no workspace tab" in cli(
        "session", "new", "--before", workspace, "--no-select", expect_error=True)
    assert cli("tree", json_result=True)["tree"] == before["tree"]
    preceding = cli("session", "new", "--before", primary_id, "--no-select", json_result=True)
    following = cli("session", "new", "--after", secondary_id, "--no-select", json_result=True)
    layout = cli("tree", json_result=True)
    target = next(project for project in layout["tree"]["workspaces"] if project["id"] == destination)
    assert [tab["left"] for tab in target["tabs"]] == [
        preceding["surface"], primary["surface"], following["surface"], anchor["surface"], third["surface"]]
    assert layout["tree"]["active"] == before["tree"]["active"]
    assert target["active_tab"] == next(p["active_tab"] for p in before["tree"]["workspaces"] if p["id"] == destination)
    assert target["tabs"][1]["focus"] == next(
        tab["focus"] for p in before["tree"]["workspaces"] for tab in p["tabs"] if tab["left"] == primary["surface"])
    empty_root = root / "Background project"
    empty_root.mkdir()
    empty = cli("workspace", "new", str(empty_root), json_result=True)
    cli("workspace", "select", workspace)
    background_tabs = [cli("session", "new", "--workspace", empty, "--no-select", json_result=True)
                       for _ in range(3)]
    before_enter = cli("tree", json_result=True)["tree"]
    assert before_enter["active"] == workspace
    assert next(item["active_tab"] for item in before_enter["workspaces"] if item["id"] == empty) is None
    first, second, third = (tab["session"]["id"] for tab in background_tabs)
    shuffled = cli("session", "move", "--before", first, "--target", second, "--target", third,
                   json_result=True)["tree"]
    assert shuffled["active"] == workspace
    shuffled_project = next(item for item in shuffled["workspaces"] if item["id"] == empty)
    assert [tab["left"] for tab in shuffled_project["tabs"]] == [
        background_tabs[index]["surface"] for index in (1, 2, 0)]
    assert shuffled_project["active_tab"] is None, shuffled_project
    entered = cli("workspace", "select", empty, json_result=True)["tree"]
    empty_project = next(item for item in entered["workspaces"] if item["id"] == empty)
    assert entered["active"] == empty and empty_project["active_tab"] == empty_project["tabs"][0]["id"]
    for tab in background_tabs:
        cli("terminal", "close", "--surface", tab["surface"])
        cli("session", "terminate", tab["session"]["id"])
    cli("workspace", "close", empty)
    cli("workspace", "select", destination)
    reordered = cli("workspace", "move", "--target", destination, "--to", "top", json_result=True)
    assert reordered["tree"]["workspaces"][0]["id"] == destination
    assert cli("workspace", "go", "--to", "prev", json_result=True) == workspace
    cursor = cli("events", "--once", json_result=True)["cursor"]
    cli("session", "type", "exit 0", "--id", third_id, "--enter")
    assert cli("session", "wait", "--exit", "--id", third_id, "--timeout", "2") == "0"

    def exited():
        batch = cli("events", "--once", "--after", str(cursor), "--kind", "exited", json_result=True)
        return next((event for event in batch["events"] if event["session"] == third_id), None)

    assert until(exited)["workspace"] == destination
    cursor = cli("events", "--once", json_result=True)["cursor"]
    cli("session", "split", "close", "--target", primary_id, "--force")

    def split_exited():
        batch = cli("events", "--once", "--after", str(cursor), "--kind", "exited", json_result=True)
        return next((event for event in batch["events"] if event["session"] == secondary_id), None)

    assert until(split_exited)["workspace"] == destination
    return destination


def check_batch_close(workspace, destination, cli):
    keep = cli("session", "new", "--workspace", workspace, "--name", "Keep open", json_result=True)
    split = cli("session", "new", "--workspace", workspace, "--name", "Close split", json_result=True)
    left = split["session"]["id"]
    secondary = cli("session", "split", "visibility", "on", "--target", left, json_result=True)
    right = secondary["session"]["id"]
    cli("session", "split", "visibility", "off", "--target", left)
    job = cli("session", "new", "--workspace", destination, "--", "/bin/sleep", "60", json_result=True)
    busy = job["session"]["id"]
    cli("session", "select", "--target", keep["session"]["id"])
    before = cli("tree", json_result=True)["tree"]
    args = ("session", "close", "--target", right, "--target", busy, "--target", left)
    assert "busy terminal" in cli(*args, expect_error=True)
    assert "session has no workspace tab" in cli(*args, "--target", workspace, "--force", expect_error=True)
    assert cli("tree", json_result=True)["tree"] == before
    expected = {left, right, busy}
    live = {item["id"] for item in cli("session", "list", json_result=True) if item["status"]["state"] == "running"}
    assert expected <= live
    cursor = cli("events", "--once", json_result=True)["cursor"]
    closed = cli(*args, "--force", json_result=True)
    expected_tabs = [tab["id"] for surface in (split["surface"], job["surface"])
                     for project in before["workspaces"] for tab in project["tabs"]
                     if tab["left"] == surface]
    assert closed == {"affected": 2, "tabs": expected_tabs, "closed": [left, right, busy],
                      "pending": []}, closed
    assert not any(process_exists(launch["session"]["pid"]) for launch in (split, secondary, job))
    after = cli("tree", json_result=True)
    assert after["tree"]["active"] == workspace
    assert not expected.intersection(surface["session"] for surface in after["surfaces"])
    assert any(surface["session"] == keep["session"]["id"] for surface in after["surfaces"])
    before_active = next(project["active_tab"] for project in before["workspaces"] if project["id"] == workspace)
    after_active = next(project["active_tab"] for project in after["tree"]["workspaces"]
                        if project["id"] == workspace)
    assert after_active == before_active
    layouts = cli("events", "--once", "--after", str(cursor), "--kind", "layout", json_result=True)["events"]
    closed_layouts = [event for event in layouts if event["surface"] is None]
    assert [event["workspace"] for event in closed_layouts] == [workspace, destination], closed_layouts
    assert len({event["revision"] for event in closed_layouts}) == 1, closed_layouts

    def exits():
        events = cli("events", "--once", "--after", str(cursor), "--kind", "exited", json_result=True)["events"]
        return {event["session"]: event["workspace"] for event in events if event["session"] in expected}

    until(lambda: exits() == {left: workspace, right: workspace, busy: destination})
    assert "session has no workspace tab" in cli("session", "close", "--target", left, "--force", expect_error=True)


def process_exists(pid):
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    return True


def check_undoable_close(workspace, destination, cli):
    a = cli("session", "new", "--workspace", workspace, "--name", "Undo split", json_result=True)
    left = a["session"]["id"]
    b = cli("session", "split", "visibility", "on", "--target", left, "--axis", "horizontal",
            json_result=True)
    right = b["session"]["id"]
    cli("session", "focus", "right", "--target", left)
    cli("session", "split", "visibility", "off", "--target", left)
    c = cli("session", "new", "--workspace", destination, "--name", "Undo another tab", json_result=True)
    other = c["session"]["id"]
    cli("session", "select", "--target", left)
    before = cli("tree", json_result=True)
    report = cli("session", "close", "--undoable", "--force", "--target", other, "--target", right,
                 json_result=True)
    assert report["undoable"] and report["affected"] == 2, report
    assert report["sessions"] == [other, left, right], report
    hidden = cli("tree", json_result=True)
    assert hidden["undoable_close"] == report["undoID"]
    assert not {left, right, other}.intersection(surface["session"] for surface in hidden["surfaces"])
    assert all(process_exists(launch["session"]["pid"]) for launch in (a, b, c))

    reopened = cli("session", "undo", "--target", report["undoID"], json_result=True)
    assert "undoable_close" not in reopened
    assert reopened["tree"]["active"] == workspace
    assert [(project["id"], project["tabs"]) for project in reopened["tree"]["workspaces"]] == [
        (project["id"], project["tabs"]) for project in before["tree"]["workspaces"]]
    restored = {surface["session"] for surface in reopened["surfaces"]}
    assert {left, right, other} <= restored
    assert all(process_exists(launch["session"]["pid"]) for launch in (a, b, c))
    assert "no longer undoable" in cli("session", "undo", "--target", report["undoID"], expect_error=True)

    expiring = cli("session", "close", "--undoable", "--force", "--target", other, json_result=True)
    assert process_exists(c["session"]["pid"])
    until(lambda: not process_exists(c["session"]["pid"]), timeout=15)
    assert "no longer undoable" in cli("session", "undo", "--target", expiring["undoID"], expect_error=True)
    item = next(item for item in cli("recent", "list", json_result=True) if item["sessions"] == [other])
    reopened = cli("recent", "open", item["id"][:12], json_result=True)
    assert reopened["complete"] and reopened["item"] == item, reopened
    reopened_surface = next(surface for surface in reopened["layout"]["surfaces"] if surface["id"] == c["surface"])
    assert reopened_surface["session"] and reopened_surface["session"] != other, reopened_surface


def check_recent(root, cli):
    cli("recent", "clear")
    project = root / "Recent layouts"
    project.mkdir()
    workspace = cli("workspace", "new", str(project), json_result=True)
    shell = cli("session", "new", "--workspace", workspace, "--name", "Remember split", json_result=True)
    left = shell["session"]["id"]
    split = cli("session", "split", "visibility", "on", "--target", left, "--axis", "horizontal",
                json_result=True)
    right = split["session"]["id"]
    cli("session", "resize", "--split-ratio", "0.61", "--target", right)
    cli("session", "close", "--target", right, "--force")
    cli("workspace", "rename", workspace, "Current layouts")
    cli("workspace", "collapse", "--target", workspace)
    cli("workspace", "close", workspace)
    items = cli("recent", "list", json_result=True)
    assert [item["kind"] for item in items] == ["workspace", "tab"], items
    assert items[1]["sessions"] == [left, right]
    reply = cli("recent", "open", items[1]["id"], json_result=True)
    assert reply["complete"] and reply["item"] == items[1], reply
    layout = reply["layout"]
    project = next(project for project in layout["tree"]["workspaces"] if project["id"] == workspace)
    assert project["name"] == "Current layouts" and project.get("collapsed") is True, project
    [tab] = project["tabs"]
    assert (tab["left"], tab["right"], tab["split_axis"], tab["ratio"]) == (
        shell["surface"], split["surface"], "horizontal", 610), tab
    mapping = {surface["id"]: surface["session"] for surface in layout["surfaces"]}
    new_left, new_right = mapping[tab["left"]], mapping[tab["right"]]
    assert new_left and new_right and not {left, right}.intersection([new_left, new_right])
    assert cli("recent", "list", json_result=True) == []

    undo = cli("session", "close", "--undoable", "--target", new_right, "--force", json_result=True)
    [recent] = cli("recent", "list", json_result=True)
    assert recent["sessions"] == [new_left, new_right]
    restored = cli("recent", "open", json_result=True)["layout"]
    mapping = {surface["id"]: surface["session"] for surface in restored["surfaces"]}
    assert mapping[tab["left"]] == new_left and mapping[tab["right"]] == new_right
    assert "no longer undoable" in cli("session", "undo", "--target", undo["undoID"], expect_error=True)
    undo = cli("session", "close", "--undoable", "--target", new_right, "--force", json_result=True)
    cli("recent", "clear")
    cli("session", "undo", "--target", undo["undoID"])
    assert "no recently closed items" in cli("recent", "open", expect_error=True)

    sessions = {}
    for name in "ABCDE":
        launch = cli("session", "new", "--workspace", workspace, "--name", name, json_result=True)
        sessions[name] = launch["session"]["id"]
    cli("session", "close", "--force", "--target", sessions["B"], "--target", sessions["C"],
        "--target", sessions["D"])
    entries = {item["title"]: item["id"] for item in cli("recent", "list", json_result=True)}
    for name, expected in [("D", "ADE"), ("B", "ABDE"), ("C", "ABCDE")]:
        layout = cli("recent", "open", entries[name], json_result=True)["layout"]
        project = next(project for project in layout["tree"]["workspaces"] if project["id"] == workspace)
        assert [tab["name"] for tab in project["tabs"]] == ["Remember split", *expected], project

    for index in range(21):
        project = root / f"Recent cap {index:02}"
        project.mkdir()
        recent_id = cli("workspace", "new", str(project), json_result=True)
        cli("workspace", "close", recent_id)
    items = cli("recent", "list", json_result=True)
    assert [item["title"] for item in items] == [f"Recent cap {index:02}" for index in range(20, 0, -1)]
    reply = cli("recent", "open", json_result=True)
    assert reply["item"] == items[0] and reply["layout"]["tree"]["active"] == items[0]["workspace"]
    cli("recent", "clear")
    assert cli("recent", "list", json_result=True) == []


def check_undo_order(root, cli):
    project = root / "Undo order"
    project.mkdir()
    workspace = cli("workspace", "new", str(project), json_result=True)
    a, b, c = [cli("session", "new", "--workspace", workspace, "--name", name, json_result=True)
               for name in ("A", "B", "C")]
    close = cli("session", "close", "--undoable", "--force", "--target", a["session"]["id"],
                "--target", c["session"]["id"], json_result=True)
    unrelated = [cli("session", "new", "--before", b["session"]["id"], "--no-select", "--name", name,
                     json_result=True) for name in ("X", "Y", "Z")]
    opened = cli("session", "undo", "--target", close["undoID"], json_result=True)
    order = next(project["tabs"] for project in opened["tree"]["workspaces"] if project["id"] == workspace)
    assert [tab["left"] for tab in order] == [tab["surface"] for tab in [*unrelated, a, b, c]], order


def session_helper_pid(session):
    helper = int(subprocess.check_output(["/bin/ps", "-o", "ppid=", "-p", str(session["pid"])]))
    owner = subprocess.check_output(["/bin/ps", "-o", "comm=", "-p", str(helper)], text=True).strip()
    assert helper > 1 and Path(owner).name == "tuty-session", owner
    return helper


def check_close_pending(root, socket, workspace, cli):
    heartbeat = root / "pending-close-heartbeat"
    writer = ("import sys, time\n"
              "with open(sys.argv[1], 'ab', buffering=0) as f:\n"
              "    while True:\n"
              "        f.write(b'X')\n"
              "        time.sleep(0.02)\n")
    paused = cli("session", "new", "--workspace", workspace, "--",
                 "/usr/bin/python3", "-c", writer, str(heartbeat), json_result=True)["session"]
    healthy = cli("session", "new", "--workspace", workspace, "--", "/bin/sleep", "60",
                  json_result=True)["session"]
    until(lambda: heartbeat.exists() and heartbeat.stat().st_size)
    helper = session_helper_pid(paused)
    os.kill(helper, signal.SIGSTOP)
    try:
        result = subprocess.run(
            [BIN / "tuty", "--socket", socket, "--json", "session", "close", "--force",
             "--target", paused["id"], "--target", healthy["id"]],
            capture_output=True, text=True, timeout=5,
        )
        report = json.loads(result.stdout)
        assert result.returncode and report["affected"] == 2, result
        assert len(report["tabs"]) == 2 and report["closed"] == [healthy["id"]], report
        assert report["pending"] == [paused["id"]], report
        assert not process_exists(healthy["pid"])
        state = json.loads((root / "layout.json").read_text())
        assert paused["id"] in state["pending_close"]
        size = heartbeat.stat().st_size
        until(lambda: heartbeat.stat().st_size > size)
    finally:
        os.kill(helper, signal.SIGCONT)
    until(lambda: not process_exists(paused["pid"]))
    until(lambda: paused["id"] not in json.loads((root / "layout.json").read_text())["pending_close"])
    until(lambda: any(item["id"] == paused["id"] and item["status"]["state"] == "exited"
                      for item in cli("session", "list", json_result=True)))


def close_after_losing_helper(root, socket, workspace, finish, cli):
    heartbeat = root / "lost-owner-heartbeat"
    writer = ("import pathlib, signal, sys, time\n"
              "signal.signal(signal.SIGHUP, signal.SIG_IGN)\n"
              "finish = pathlib.Path(sys.argv[2])\n"
              "with open(sys.argv[1], 'ab', buffering=0) as f:\n"
              "    while not finish.exists():\n"
              "        f.write(b'X')\n"
              "        time.sleep(0.02)\n")
    session = cli("session", "new", "--workspace", workspace, "--", "/usr/bin/python3",
                  "-c", writer, str(heartbeat), str(finish), json_result=True)["session"]
    until(lambda: heartbeat.exists() and heartbeat.stat().st_size)
    os.kill(session_helper_pid(session), signal.SIGKILL)
    until(lambda: any(item["id"] == session["id"] and item["status"]["state"] == "failed"
                      for item in cli("session", "list", json_result=True)))
    size = heartbeat.stat().st_size
    until(lambda: heartbeat.stat().st_size > size)
    assert "--force" in cli("session", "close", "--target", session["id"], expect_error=True)
    assert session["id"] not in json.loads((root / "layout.json").read_text()).get("pending_close", [])
    result = subprocess.run(
        [BIN / "tuty", "--socket", socket, "--json", "session", "close", "--force",
         "--target", session["id"]], capture_output=True, text=True, timeout=5,
    )
    report = json.loads(result.stdout)
    assert result.returncode and report["closed"] == [] and report["pending"] == [session["id"]], result
    assert session["id"] in json.loads((root / "layout.json").read_text())["pending_close"]
    return session, heartbeat


def check_agent_mail(root, socket, cli, sender):
    projects = []
    for name in ("Agent inbox A", "Agent inbox B"):
        path = root / name
        path.mkdir()
        workspace = cli("workspace", "new", str(path), json_result=True)
        shell = cli("session", "new", "--workspace", workspace, "--no-select", json_result=True)
        projects.append((workspace, shell["session"]["id"], shell["surface"]))
    (workspace, first, surface), (_, second, _) = projects
    before = cli("tree", json_result=True)
    delivery = cli("msg", "send", "--all", "--as", sender, "Agent broadcast", json_result=True)
    assert {first, second} <= set(delivery["queued"]) and sender not in delivery["queued"], delivery
    local = cli("msg", "send", "--all", "--workspace", workspace, "--as", sender,
                "Only project A", json_result=True)
    assert local["queued"] == [first], local
    wire = Wire(socket)
    try:
        response = wire.request("tree", {"revision": before["tree"]["revision"],
                                         "activity_revision": before["activity_revision"]})["value"]
    finally:
        wire.close()
    assert response["tree"]["revision"] == before["tree"]["revision"]
    assert next(item["pending_messages"] for item in response["surfaces"] if item["id"] == surface) == 2
    command = [BIN / "tuty", "--socket", socket, "--json", "msg", "read", "--as", first, "--ack"]
    with subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as a, \
            subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as b:
        batches = [json.loads(process.communicate(timeout=5)[0]) for process in (a, b)]
        assert a.returncode == b.returncode == 0
    assert sorted(len(batch["messages"]) for batch in batches) == [0, 2], batches
    assert next(batch["acked"] for batch in batches if batch["messages"]) == [delivery["id"], local["id"]]
    assert cli("msg", "read", "--as", second, "--ack", json_result=True)["acked"] == [delivery["id"]]
    quiet = cli("msg", "send", "--to", second, "--as", sender, "Quiet acknowledgement", json_result=True)
    replied = subprocess.run([BIN / "tuty", "--socket", socket, "msg", "read", "--as", second, "--ack"],
                             capture_output=True, timeout=5)
    assert replied.returncode == 0 and not replied.stdout and not replied.stderr, replied
    assert cli("msg", "ack", "--as", second, quiet["id"], json_result=True) == []
    after = cli("tree", json_result=True)
    assert after["activity_revision"] > response["activity_revision"]
    assert "pending_messages" not in next(item for item in after["surfaces"] if item["id"] == surface)
    check_agent_listeners(root, socket, cli, first, second)


def check_agent_listeners(root, socket, cli, first, second):
    def listener(id, *handler, seconds=6, path=socket):
        return [BIN / "tuty", "--socket", path, "msg", "listen", "--as", id,
                "--once", "--handler-timeout", str(seconds), "--", *handler]

    primary = root / "adapter-a.json"
    secondary = root / "adapter-b.json"
    retried = root / "adapter-retry.json"
    accept = root / "adapter-a-accept"
    payload = "Real first message\n$(literal text)"
    message = cli("msg", "send", "--as", second, "--to", first, payload, json_result=True)
    script = (
        "import json,os,subprocess,sys,time; from pathlib import Path; "
        "mail=json.load(sys.stdin); assert os.environ['TUTY_SESSION_ID']==mail['to']; "
        "Path(sys.argv[1]).write_text(json.dumps(mail)); "
        "exec('while not Path(sys.argv[2]).exists(): time.sleep(0.01)'); "
        "os.chdir(Path(sys.argv[1]).parent / 'Agent inbox A'); "
        "subprocess.run([sys.argv[3],'msg','send','--to',mail['from'],'Adapter reply'],check=True)"
    )
    shell_adapter = ["/bin/sh", "-c", 'cat > "$1"', "adapter"]
    with subprocess.Popen(listener(second, *shell_adapter, secondary),
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE) as reply_receiver, \
            subprocess.Popen(listener(first, sys.executable, "-c", script, primary, accept, BIN / "tuty",
                                      path=socket.name), cwd=root,
                             env=dict(os.environ, TUTY_SESSION_ID=second, TUTY_SOCKET="wrong.sock"),
                             stdout=subprocess.PIPE, stderr=subprocess.PIPE) as receiver:
        try:
            until(lambda: primary.exists() and primary.stat().st_size)
            expected = {"id": message["id"], "from": second, "to": first, "body": payload}
            assert json.loads(primary.read_text()) == expected
            assert cli("msg", "read", "--as", first, json_result=True)["messages"] == [expected]
            duplicate = subprocess.run(listener(first, "/usr/bin/true"), capture_output=True, timeout=3)
            assert duplicate.returncode and b"already has a mailbox listener" in duplicate.stderr, duplicate
            assert payload not in cli("session", "text", first)
            assert reply_receiver.poll() is None and not secondary.exists()
            accept.touch()
            _, error = receiver.communicate(timeout=8)
            assert receiver.returncode == 0, error
            _, error = reply_receiver.communicate(timeout=8)
            assert reply_receiver.returncode == 0, error
        finally:
            accept.touch()
            for process in (receiver, reply_receiver):
                if process.poll() is None:
                    process.terminate()
                    process.communicate(timeout=5)
    assert cli("msg", "read", "--as", first, json_result=True)["messages"] == []
    reply = json.loads(secondary.read_text())
    assert reply["from"] == first and reply["to"] == second and reply["body"] == "Adapter reply"
    assert cli("msg", "read", "--as", second, json_result=True)["messages"] == []

    worker = ("import os,sys,time; from pathlib import Path; "
              "Path(sys.argv[1]).write_text(str(os.getpid())); time.sleep(30)")
    for stop in ("timeout", "SIGTERM"):
        started = root / f"adapter-worker-{stop}"
        delivery = cli("msg", "send", "--as", first, "--to", second, stop, json_result=True)
        expected = {"id": delivery["id"], "from": first, "to": second, "body": stop}
        command = listener(second, "/bin/sh", "-c", '"$@" >/dev/null 2>&1 & wait', "adapter",
                           sys.executable, "-c", worker, started, seconds=1 if stop == "timeout" else 6)
        with subprocess.Popen(command, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE) as receiver:
            pid = int(until(lambda: started.read_text() if started.exists() else None))

            def worker_stopped():
                result = subprocess.run(["/bin/ps", "-p", str(pid), "-o", "stat="],
                                        capture_output=True, text=True, timeout=2)
                return not result.stdout.strip() or result.stdout.lstrip().startswith("Z")

            try:
                if stop == "SIGTERM":
                    receiver.terminate()
                _, error = receiver.communicate(timeout=5)
                if stop == "timeout":
                    assert receiver.returncode and b"adapter timed out" in error, error
                else:
                    assert receiver.returncode == 0, error

                until(worker_stopped, timeout=2)
            finally:
                if not worker_stopped():
                    os.kill(pid, signal.SIGKILL)
        assert cli("msg", "read", "--as", second, json_result=True)["messages"] == [expected]
        accepted = subprocess.run(listener(second, *shell_adapter, retried), capture_output=True, timeout=8)
        assert accepted.returncode == 0, accepted.stderr
        assert json.loads(retried.read_text()) == expected
        assert cli("msg", "read", "--as", second, json_result=True)["messages"] == []


def check_large_terminal_buffer(root, socket, cli):
    # Keep the process alive after printing so the request reads history, not the archived viewport.
    token = "क्‍ष"
    child = ("import sys,time; sys.stdout.write((" + repr(token * 250 + "\n")
             + ") * 9800 + 'END\\n'); sys.stdout.flush(); time.sleep(60)")
    wire = Wire(socket)
    try:
        session = wire.request("create", {
            "cwd": str(root), "program": sys.executable, "args": ["-c", child],
            "size": {"columns": 500, "rows": 24, "cell_width": 8, "cell_height": 16},
        })["value"]["id"]
    finally:
        wire.close()
    try:
        until(lambda: "END" in cli("session", "text", session).splitlines(), timeout=15)
        body = cli("session", "text", session, "--all", json_result=True)
        assert body.endswith("\nEND") and body.count(token) == 2_450_000
    finally:
        cli("session", "terminate", session)


def main():
    root = Path(tempfile.mkdtemp(prefix="tuty-automation-", dir="/tmp"))
    root.chmod(0o700)
    print(f"Automation artifacts: {root}", flush=True)
    socket = root / "control.sock"
    finish_orphan = root / "finish-lost-owner"
    launch_marker = root / "launch.json"
    release_hook = root / "release-launch"
    removed_hook_marker = root / "removed-hook-ran"
    hook_script = root / "launch.py"
    hook_script.write_text(
        "import os, time\n"
        "from pathlib import Path\n"
        f"target = Path({str(launch_marker)!r})\n"
        "temporary = target.with_suffix('.tmp')\n"
        "temporary.write_text(os.environ['TUTY_EVENT_JSON'])\n"
        "temporary.replace(target)\n"
        f"release = Path({str(release_hook)!r})\n"
        "while not release.exists(): time.sleep(0.01)\n"
    )
    config = root / "trusted.toml"
    zsh_config = root / "zsh"
    zsh_config.mkdir()
    (zsh_config / ".zprofile").write_text("export TUTY_DUPLICATE_PROFILE=loaded\n")
    environment = dict(os.environ, SHELL="/bin/zsh", ZDOTDIR=str(zsh_config))
    environment.pop("TUTY_DUPLICATE_PROFILE", None)
    original_config = f"""
[[hooks]]
id = "record-launch"
on = "app.launched"
program = "/usr/bin/python3"
args = [{json.dumps(str(hook_script))}]

[[hooks]]
id = "fail-on-mail"
on = "message"
program = "/usr/bin/false"

[[hooks]]
id = "record-progress"
on = "progress"
program = "/usr/bin/true"

[[hooks]]
id = "keep-layout"
on = "layout"
program = "/usr/bin/true"
"""
    removed_hook = f"""
[[hooks]]
id = "remove-layout"
on = "layout"
program = "/usr/bin/touch"
args = [{json.dumps(str(removed_hook_marker))}]
"""
    config.write_text(original_config + removed_hook)
    server = AppProcess(socket, config=config, env=environment)

    def cli(*args, json_result=False, expect_error=False):
        result = subprocess.run(
            [BIN / "tuty", "--socket", socket, *(["--json"] if json_result else []), *args],
            text=True, capture_output=True, timeout=8,
        )
        if expect_error:
            assert result.returncode, result.stdout
            return result.stderr
        assert not result.returncode, (args, result.stderr)
        return json.loads(result.stdout) if json_result else result.stdout.strip()

    try:
        until(socket.exists)
        until(launch_marker.exists)
        assert json.loads(launch_marker.read_text())["kind"] == "app.launched"

        def hook_state(id):
            return next(hook for hook in cli("hooks", "list", json_result=True)["hooks"] if hook["id"] == id)

        project = root / "Project"
        project.mkdir()
        workspace = cli("workspace", "new", str(project), json_result=True)
        assert hook_state("record-launch")["running_sequence"] is not None
        assert hook_state("remove-layout")["pending"] == 1
        assert hook_state("keep-layout")["pending"] == 1
        config.write_text(original_config)
        reloaded = cli("hooks", "reload", json_result=True)
        assert reloaded["revision"] == 1
        assert not any(hook["id"] == "remove-layout" for hook in reloaded["hooks"])
        assert hook_state("keep-layout")["pending"] == 1
        release_hook.touch()
        until(lambda: hook_state("record-launch")["completed"] == 1)
        until(lambda: hook_state("keep-layout")["completed"] == 1)
        assert not removed_hook_marker.exists()
        config.write_text(original_config + "\ninvalid configuration")
        assert cli("hooks", "reload", expect_error=True)
        assert cli("hooks", "list", json_result=True)["revision"] == 1
        config.write_text(original_config)
        cli("workspace", "rename", workspace, "Project alias")
        renamed = cli("tree", json_result=True)["tree"]["workspaces"][0]
        assert renamed["name"] == "Project alias" and Path(renamed["root"]).samefile(project)
        other = cli("tab", "new", "--workspace", workspace, "--name", "Shell", json_result=True)
        build = cli("session", "new", "--command", "printf 'HEADLESS_BUILD\n'; exec /bin/sh",
                    "--workspace", workspace, "--cwd", str(project), "--name", "Build", json_result=True)
        id = build["session"]["id"]
        surface = build["surface"]
        until(lambda: "HEADLESS_BUILD" in cli("session", "text", id))
        # The child uses inherited socket and session targeting, without the caller's flags.
        cli("session", "type", shlex.quote(str(BIN / "tuty")) + " session status 'Running tests'", "--id", id, "--enter")
        until(lambda: cli("tree", json_result=True)["activity"].get(id, {}).get("status") == "Running tests")
        def progress():
            return cli("tree", json_result=True)["activity"][id]["progress"]

        cursor = cli("events", "--once", json_result=True)["cursor"]
        cli("session", "type", r"printf '\033]9;4;1;37\007'", "--id", id, "--enter")
        until(lambda: progress() == {"state": "normal", "percent": 37})
        cli("session", "progress", "pause", "--id", id)
        assert progress() == {"state": "paused", "percent": 37}
        cli("session", "type", r"printf '\033]9;4;0\033\\'", "--id", id, "--enter")
        until(lambda: progress() is None)
        updates = cli("events", "--once", "--kind", "progress", "--after", str(cursor), json_result=True)
        assert [e["update"]["source"] for e in updates["events"]] == ["osc", "cli", "osc"], updates
        assert updates["events"][-1]["update"]["reason"] == "explicit"
        cli("session", "progress", "101", "--id", id, expect_error=True)
        cli("session", "progress", "43", "--id", id)
        until(lambda: hook_state("record-progress")["completed"] >= 2)
        assert hook_state("record-progress")["completed"] == 2
        cli("session", "notify", "Tests started", "--id", id)
        tabs = cli("tree", json_result=True)["tree"]["workspaces"][0]["tabs"]
        shell_tab = next(tab["id"] for tab in tabs if tab["left"] == other["surface"])
        peer = other["session"]["id"]
        payload = "MAILBOX_ONLY_FIRST_REQUEST"
        found = cli("msg", "send", "--to", id, "--as", peer, payload, json_result=True)
        assert found["queued"] == [id] and not found["rejected"], found
        selection_cursor = cli("events", "--once", json_result=True)["cursor"]
        cli("terminal", "move", "right", "--surface", surface, "--tab", shell_tab)
        selection = cli("events", "--once", "--after", str(selection_cursor),
                        "--kind", "session.selected,pane.focused", json_result=True)["events"]
        assert [event["kind"] for event in selection] == ["session.selected"], selection
        focus_cursor = cli("events", "--once", json_result=True)["cursor"]
        cli("terminal", "focus", "--surface", other["surface"])
        cli("terminal", "focus", "--surface", surface)
        focus = cli("events", "--once", "--after", str(focus_cursor),
                    "--kind", "session.selected,pane.focused", json_result=True)["events"]
        assert focus and all(event["kind"] == "pane.focused" for event in focus), focus
        assert focus[-1]["session"] == id, focus
        tree = cli("tree", json_result=True)
        assert any(pane["id"] == surface and pane["session"] == id for pane in tree["surfaces"])
        assert tree["tree"]["workspaces"][0]["tabs"][0]["right"] == surface
        cli("session", "rename", "--target", id, "Split build")
        cli("session", "select", "--target", peer)
        split = cli("session", "focus", "primary", "--target", id, json_result=True)["tree"]["workspaces"][0]["tabs"][0]
        assert split["name"] == "Split build" and split["focus"] == other["surface"], split
        swapped = cli("session", "swap", "--target", id, json_result=True)
        flipped = swapped["tree"]["workspaces"][0]["tabs"][0]
        assert flipped["left"] == surface and flipped["right"] == other["surface"], flipped
        assert flipped["focus"] == split["focus"], flipped
        assert cli("session", "resize", "--split-ratio", "0.65", "--target", id, json_result=True) == {"ratio": 0.65}
        assert cli("session", "resize", "--grow-split", "0.1", "--target", peer, json_result=True) == {"ratio": 0.55}
        restored = cli("session", "swap", "--target", peer, json_result=True)["tree"]["workspaces"][0]["tabs"][0]
        assert restored["right"] == surface and restored["ratio"] == 550, restored
        paste = [BIN / "tuty", "--socket", socket, "session", "paste", "--target", id, "--stdin"]
        for invalid in ("", "abc\0def"):
            rejected = subprocess.run(paste, input=invalid, text=True, capture_output=True, timeout=4)
            assert rejected.returncode and "nonempty UTF-8 text without NUL" in rejected.stderr, rejected
        pasted = subprocess.run(paste, input="printf '%s%s' CLI_PASTE_\x03OK",
                                text=True, capture_output=True, timeout=4)
        assert not pasted.returncode, pasted.stderr
        cli("session", "type", "", "--id", id, "--enter")
        until(lambda: "CLI_PASTE_OK" in cli("session", "text", id))
        assert "HEADLESS_BUILD" in cli("session", "text", id)
        assert tree["activity"][id]["progress"] == {"state": "normal", "percent": 43}
        assert tree["activity"][id]["notification"] == "Tests started"
        cli("session", "notify", "Peer notification", "--id", peer)
        before_seen = cli("tree", json_result=True)["tree"]
        seen_cursor = cli("events", "--once", json_result=True)["cursor"]
        cli("session", "seen", "--target", id)
        cli("session", "seen", "--target", id)
        state = cli("tree", json_result=True)
        assert state["tree"] == before_seen
        assert state["activity"][id] == {"status": "Running tests", "progress": {"state": "normal", "percent": 43}, "notification": None}
        assert state["activity"][peer]["notification"] == "Peer notification"
        notices = cli("events", "--once", "--after", str(seen_cursor), "--kind",
                      "notification", json_result=True)["events"]
        assert len(notices) == 1 and notices[0]["session"] == id, notices
        cli("session", "context", "  Review test output  ", "--target", id)
        context_set = cli("tree", json_result=True)["tree"]
        assert context_set["workspaces"][0]["tabs"][0]["context"] == "Review test output"
        assert context_set["workspaces"][0]["tabs"][0]["focus"] == restored["focus"]
        for invalid in ("  ", "a\u2028b", "a\nb", "é" * 129):
            assert "context must" in cli("session", "context", invalid, "--target", peer, expect_error=True)
        wire = Wire(socket)
        try:
            wire.request("layout", {"action": "control_tab", "session": peer,
                                    "operation": {"operation": "context"}})
        except ConnectionError:
            pass
        else:
            raise AssertionError("context without text was accepted")
        finally:
            wire.close()
        assert cli("tree", json_result=True)["tree"] == context_set
        cli("session", "context", "Review test output", "--target", peer)
        assert cli("tree", json_result=True)["tree"] == context_set
        first = cli("msg", "read", "--as", id, "--wait", "--timeout", "2", json_result=True)
        assert first["messages"] == [{"id": found["id"], "from": peer, "to": id, "body": payload}], first
        assert cli("msg", "read", "--as", id, json_result=True) == first
        assert payload not in cli("session", "text", id)
        assert cli("msg", "ack", "--as", id, found["id"], json_result=True) == [found["id"]]
        assert cli("msg", "ack", "--as", id, found["id"], json_result=True) == []
        assert not cli("msg", "read", "--as", id, json_result=True)["messages"]
        blocked = subprocess.run([BIN / "tuty", "--socket", socket, "msg", "read",
                                  "--as", id, "--wait", "--timeout", "1"], capture_output=True, timeout=4)
        assert blocked.returncode == 124, (blocked.stdout, blocked.stderr)
        sent = cli("msg", "send", "--peer", "--as", id, "Reply", json_result=True)
        assert cli("msg", "read", "--as", peer, json_result=True)["messages"][0]["id"] == sent["id"]
        assert cli("session", "wait", "--id", id, "--until", "Running tests", "--timeout", "2") == "Running tests"
        cli("session", "type", "exit 7", "--id", id, "--enter")

        def recorded_exit():
            batch = cli("events", "--once", "--after", "0", json_result=True)
            return batch if any(event["kind"] == "exited" and event["session"] == id for event in batch["events"]) else None
        assert cli("session", "wait", "--id", id, "--exit", "--timeout", "2") == "7"
        batch = until(recorded_exit)
        archived = cli("session", "text", id, json_result=True)
        assert cli("session", "text", id, "--all", json_result=True) == archived
        assert cli("session", "text", id, "--lines", "1", json_result=True) == archived.split("\n")[-1]
        assert any(event["kind"] == "message" and event["id"] == found["id"] and
                   event["session"] == id and event["from"] == peer for event in batch["events"])
        assert payload not in json.dumps(batch)
        assert any(event["kind"] == "session.selected" and event["session"] == id for event in batch["events"])
        assert any(event["kind"] == "pane.focused" and event["session"] == id for event in batch["events"])
        filtered = cli("events", "--once", "--after", "0", "--kind", "message,status", "--limit", "1",
                       json_result=True)
        assert len(filtered["events"]) == 1, filtered
        assert filtered["events"][0]["update"]["kind"] == "status", filtered
        resumed = cli("events", "--once", "--run", filtered["run"], "--after", str(filtered["cursor"]),
                      "--kind", "message", json_result=True)
        assert [event["id"] for event in resumed["events"]] == [found["id"], sent["id"]], resumed
        assert "event run changed" in cli("events", "--once", "--run", "another-run",
                                         "--after", "0", expect_error=True)
        until(lambda: hook_state("fail-on-mail")["failures"] == 2)
        assert hook_state("fail-on-mail")["last_failure"]
        stale = subprocess.run([BIN / "tuty", "--socket", socket, "msg", "send", "--to", id,
                                "--as", peer, "stale", "--json"], capture_output=True, timeout=4)
        assert stale.returncode and json.loads(stale.stdout)["rejected"] == [[id, "exited"]], stale
        assert "has exited" in cli("session", "wait", "--id", id, "--until", "idle", expect_error=True)
        check_stalled_request(root, peer, ["msg", "read", "--wait"], "read_messages")
        check_stalled_request(root, peer, ["session", "wait", "--exit"], "observe_session")
        check_listener_ipc_stop(root, peer)
        check_listener_reconnect(root, peer)
        assert not batch["missed"]
        assert any(event["kind"] == "exited" and event["session"] == id and
                   event["status"] == {"state": "exited", "code": 7} for event in batch["events"])
        assert any(event["kind"] == "activity" and event["session"] == id for event in batch["events"])
        assert any(event["kind"] == "layout" and event["surface"] == surface for event in batch["events"])
        assert "Exited" in cli("session", "type", "printf SHOULD_NOT_APPEAR", "--id", id, "--enter", expect_error=True)
        assert "SHOULD_NOT_APPEAR" not in cli("session", "text", other["session"]["id"])
        check_live_directory(root, socket, workspace, cli)
        check_split_close(workspace, cli)
        destination = check_tab_navigation(root, workspace, cli)
        check_batch_close(workspace, destination, cli)
        check_undoable_close(workspace, destination, cli)
        check_recent(root, cli)
        check_undo_order(root, cli)
        check_close_pending(root, socket, workspace, cli)
        orphan, heartbeat = close_after_losing_helper(root, socket, workspace, finish_orphan, cli)
        detached = cli("session", "new", "--workspace", workspace, "--name", "Detach and restart", json_result=True)
        detached_id = detached["session"]["id"]
        cli("session", "move", destination, "--target", detached_id)
        cli("terminal", "close", "--surface", detached["surface"])
        before_restart = cli("events", "--once", json_result=True)
        cli("session", "status", "--id", detached_id, "Detached before restart")
        last = cli("events", "--once", "--after", str(before_restart["cursor"]), "--kind", "status", json_result=True)
        assert [event["workspace"] for event in last["events"] if event["session"] == detached_id] == [destination]
        reopen = cli("session", "new", "--workspace", workspace, "--", "/bin/sleep", "60",
                     json_result=True)["session"]
        undo = cli("session", "close", "--target", reopen["id"], "--undoable", "--force", json_result=True)
        shutdown_child = root / "finish-lost-undo"
        lost = cli("session", "new", "--workspace", workspace, "--", "/usr/bin/python3", "-c",
                   "import pathlib,sys,time\n"
                   "while not pathlib.Path(sys.argv[1]).exists(): time.sleep(0.01)",
                   str(shutdown_child), json_result=True)
        lost_session = lost["session"]
        lost_undo = cli("session", "close", "--target", lost_session["id"], "--undoable", "--force",
                        json_result=True)
        os.kill(session_helper_pid(lost_session), signal.SIGKILL)
        shutdown_child.touch()
        until(lambda: not process_exists(lost_session["pid"]))
        remembered_root = root / "Recent restart"
        remembered_root.mkdir()
        remembered_project = cli("workspace", "new", str(remembered_root), json_result=True)
        cli("workspace", "close", remembered_project)
        remembered = cli("recent", "list", json_result=True)[0]

        cli("session", "progress", "indeterminate", "--id", detached_id)
        # Crash only the workspace owner. The detached PTY is still running.
        server.kill()
        server.wait(timeout=8)
        server = AppProcess(socket, config=config, env=environment)
        until(lambda: cli("tree", json_result=True)["activity"].get(detached_id, {}).get("progress")
              == {"state": "indeterminate"})
        assert hook_state("record-progress")["completed"] == 0
        assert remembered in cli("recent", "list", json_result=True)
        restored = cli("session", "undo", "--target", undo["undoID"], json_result=True)
        assert any(surface["session"] == reopen["id"] for surface in restored["surfaces"])
        restored_info = next(item for item in cli("session", "list", json_result=True) if item["id"] == reopen["id"])
        assert restored_info["pid"] == reopen["pid"] and restored_info["status"]["state"] == "running"
        dormant = cli("session", "undo", "--target", lost_undo["undoID"], json_result=True)
        assert any(surface["id"] == lost["surface"] and surface["session"] is None
                   for surface in dormant["surfaces"])
        replacement = cli("terminal", "restore", "--surface", lost["surface"], json_result=True)
        assert replacement["surface"] == lost["surface"] and replacement["session"]["id"] != lost_session["id"]
        assert orphan["id"] in json.loads((root / "layout.json").read_text())["pending_close"]
        retained = next(item for item in cli("session", "list", json_result=True) if item["id"] == orphan["id"])
        assert retained["pid"] == orphan["pid"] and retained["status"]["state"] == "failed", retained
        size = heartbeat.stat().st_size
        until(lambda: heartbeat.stat().st_size > size)
        finish_orphan.touch()
        until(lambda: orphan["id"] not in json.loads((root / "layout.json").read_text())["pending_close"])
        running = next(session for session in cli("session", "list", json_result=True)
                       if session["id"] == detached_id)
        assert running["pid"] == detached["session"]["pid"] and running["status"]["state"] == "running"
        after_restart = cli("events", "--once", json_result=True)
        assert after_restart["run"] != before_restart["run"]
        project = next(project for project in cli("tree", json_result=True)["tree"]["workspaces"]
                       if project["id"] == workspace)
        assert next(tab for tab in project["tabs"] if tab["id"] == shell_tab)["context"] == "Review test output"
        cleared = cli("session", "context", "--clear", "--target", peer, json_result=True)
        project = next(project for project in cleared["tree"]["workspaces"] if project["id"] == workspace)
        assert "context" not in next(tab for tab in project["tabs"] if tab["id"] == shell_tab)
        cli("session", "status", "--id", detached_id, "Detached after restart")
        cli("session", "terminate", detached_id)

        def post_restart_exit():
            current = cli("events", "--once", "--after", str(after_restart["cursor"]), "--kind", "status,exited",
                          json_result=True)
            events = [event for event in current["events"] if event["session"] == detached_id]
            return events if any(event["kind"] == "exited" for event in events) else None

        restarted_events = until(post_restart_exit)
        assert [event["kind"] for event in restarted_events] == ["activity", "exited"], restarted_events
        assert all(event["workspace"] == destination for event in restarted_events), restarted_events
        check_agent_mail(root, socket, cli, peer)
        check_large_terminal_buffer(root, socket, cli)
        print(json.dumps({"passed": True, "artifacts": str(root), "events": batch["cursor"],
                          "moved_session": id, "exit_code": 7}, indent=2))
    finally:
        finish_orphan.touch()
        server.terminate()
        server.wait(timeout=8)


if __name__ == "__main__":
    main()
