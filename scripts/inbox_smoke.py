#!/usr/bin/env python3
"""Exercise session mail with a hidden window, private shells and a local reader."""
from pathlib import Path
import subprocess
import tempfile
import time

from smoke import AppProcess, BIN, Wire, Window, until


def main():
    root = Path(tempfile.mkdtemp(prefix="tuty-inbox-", dir="/tmp"))
    print(f"Inbox artifacts: {root}", flush=True)
    control = root / "control.sock"
    server = AppProcess(control)
    wire = window = None
    try:
        wire = Wire(control)

        def layout(action, **args):
            return wire.request("layout", dict(action=action, **args))["value"]["tree"]

        def launch(name):
            path = root / name
            path.mkdir()
            workspace = layout("create_workspace", root=str(path))["active"]
            item = wire.request("launch", dict(workspace=workspace, placement={"placement": "tab"},
                                               name="Build", program="/bin/sh", args=[]))["value"]
            return workspace, item["session"]["id"], item["surface"]

        def send(sender, destination=None):
            return wire.request("send_message", {"from": sender, "target": {"kind": "sessions", "ids": [destination or owner]},
                                                  "body": "Check the build output."})["value"]["id"]

        def read(session):
            return wire.request("read_messages", {"id": session})["value"]["messages"]

        alpha, sender, _ = launch("Alpha")
        beta, owner, surface = launch("Beta")
        tree = layout("activate_workspace", workspace=beta)
        tab = next(w["active_tab"] for w in tree["workspaces"] if w["id"] == beta)
        right = wire.request("launch", dict(workspace=beta, placement={"placement": "right", "tab": tab},
                                             name="Build", program="/bin/sh", args=[]))["value"]
        other = right["session"]["id"]
        layout("use_terminal_title", tab=tab)
        layout("focus", surface=surface)
        window = Window(root, None)
        command = window.command

        def shown(name):
            return command("find id:" + name)["elements"]

        def open_mail(name="Open Inbox"):
            command("key cmd-shift-p")
            until(lambda: shown("command-palette"))
            command("type " + name)
            command("key enter")
            until(lambda: shown("mailbox-dialog"))
            # Let the centered dialog finish moving before pointer clicks.
            command("wait 220")

        def close_mail():
            command("key escape")
            until(lambda: not shown("mailbox-dialog"))

        def draft(text):
            command("click role:multilinetextinput within=mailbox-dialog")
            command("type " + text)

        def terminal_ready():
            return not shown("switching-terminal") and any(
                e["focused"] and e["label"] == "Terminal ready" for e in shown("terminal"))

        def input_target(name):
            path = root / name
            window.type(f'printf "%s" "$TUTY_SESSION_ID" > {path}')
            return until(lambda: path.read_text() if path.exists() else None)

        # Leave Scratch open in the sender's workspace before jumping from Inbox.
        layout("activate_workspace", workspace=alpha)
        until(lambda: terminal_ready() and not shown("tab-" + tab)[0].get("selected"))
        command("key cmd-j")
        until(lambda: shown("scratch-terminal") and terminal_ready())
        scratch = input_target("scratch-session")
        assert scratch not in (sender, owner, other)
        layout("activate_workspace", workspace=beta)
        until(lambda: not shown("scratch-terminal") and terminal_ready()
              and any(e.get("selected") for e in shown("tab-" + tab)))

        # Stacked titles fill the available width, exposing any space reserved for mail.
        window.type(r"printf '\033]0;Build and package the application\007'")
        names = ["tab-" + tab, "pane-title-" + surface, "pane-title-" + right["surface"]]
        until(lambda: all(shown(name) for name in names))

        def sidebar():
            command("frame 3")
            assert not shown("tab-mail-" + tab)
            return [(item["label"], item["bounds"]) for name in names for item in shown(name)]

        before = sidebar()
        assert before[1][1]["y"] < before[2][1]["y"], before
        command("screenshot " + str(root / "empty.png"))
        open_mail("Send Message")
        until(lambda: shown("mail-to-" + sender) and shown("mail-to-" + other))
        draft("Dismiss this draft")
        assert shown("mail-send")[0].get("disabled")
        close_mail()
        assert not read(sender) and not read(other)
        sibling = send(sender, other)
        assert [m["id"] for m in read(other)] == [sibling]
        assert sidebar() == before
        message = send(sender)
        assert [m["id"] for m in read(owner)] == [message]
        assert sidebar() == before
        command("screenshot " + str(root / "pending.png"))
        wire.request("acknowledge_messages", {"id": other, "messages": [sibling]})
        assert not read(other)
        open_mail()
        row = until(lambda: shown("mail-message-" + message))[0]
        assert sidebar() == before
        batch = wire.request("read_messages", {"id": owner})["value"]
        assert time.strftime("%H:%M:%S UTC", time.gmtime(batch["queued_at"][message])) in row["label"]
        assert sender[:8] in row["label"] and "Alpha" in row["label"]
        command("screenshot " + str(root / "inbox.png"))
        command("click id:mail-reply-" + message)
        until(lambda: shown("mail-to-" + sender))
        assert not shown("mail-to-" + other)
        draft("Only Alpha")
        command("screenshot " + str(root / "reply.png"))
        command("click id:mail-send")
        until(lambda: any(e["label"] == "Message queued." for e in shown("mail-notice")))
        close_mail()
        reply, = read(sender)
        assert reply["from"] == owner and reply["body"] == "Only Alpha" and not read(other)
        open_mail()
        until(lambda: shown("mail-jump-" + message))
        command("click id:mail-jump-" + message)
        until(lambda: not shown("mailbox-dialog") and wire.request("tree", {})["value"]["tree"]["active"] == alpha)
        until(terminal_ready)
        actual = input_target("jump-session")
        assert actual == sender and actual != scratch, (actual, sender, scratch)
        assert not shown("scratch-terminal")
        command("screenshot " + str(root / "scratch-jump.png"))
        assert [m["id"] for m in read(owner)] == [message]
        layout("activate_workspace", workspace=beta)
        until(lambda: any(e.get("selected") for e in shown("tab-" + tab)))
        open_mail()
        until(lambda: shown("mail-message-" + message))
        subprocess.run([BIN / "tuty", "--socket", control, "msg", "listen", "--as", owner,
                        "--once", "--", "/usr/bin/true"], check=True, timeout=8)
        until(lambda: not shown("mail-message-" + message))
        assert not read(owner)
        command("screenshot " + str(root / "consumed.png"))
        anonymous = send(None)
        until(lambda: shown("mail-message-" + anonymous))
        assert not shown("mail-reply-" + anonymous) and not shown("mail-jump-" + anonymous)
        command("click id:mail-ack-" + anonymous)
        until(lambda: not shown("mail-message-" + anonymous) and not read(owner))
        stale = send(sender)
        until(lambda: shown("mail-reply-" + stale))
        command("click id:mail-reply-" + stale)
        until(lambda: shown("mail-to-" + sender))
        draft("Keep this draft")
        wire.request("terminate", {"id": sender})
        until(lambda: not any(s["id"] == sender and s["status"]["state"] == "running"
                              for s in wire.request("list")["value"]))
        command("click id:mail-send")
        until(lambda: any("no longer available" in e["label"] for e in shown("mail-notice")))
        assert not read(other)
        assert command("find role:multilinetextinput within=mailbox-dialog")["elements"][0]["value"] == "Keep this draft"
        close_mail()
        open_mail()
        until(lambda: shown("mail-message-" + stale))
        assert not shown("mail-reply-" + stale) and not shown("mail-jump-" + stale)
        command("screenshot " + str(root / "gone.png"))
        print("Passed split sidebar stability, reply, jump, listener, external and unavailable sender checks")
    except Exception:
        if window and server.poll() is None:
            window.command("screenshot " + str(root / "failed.png"))
        raise
    finally:
        if window:
            window.disconnect()
        if wire:
            wire.close()
        if server.poll() is None:
            server.terminate()
            server.wait(timeout=8)


if __name__ == "__main__":
    main()
