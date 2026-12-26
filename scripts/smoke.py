#!/usr/bin/env python3
"""Exercise real macOS windows and PTYs with GPUI Kit's opt-in debug driver.

Build first: cargo build --workspace --features tuty-app/ui-driver
No third-party Python packages, foreground activation, or clipboard changes.
"""
import argparse
import json
import os
from pathlib import Path
import shlex
import shutil
import signal
import socket
import statistics
import struct
import subprocess
import tempfile
import time
from xml.etree import ElementTree

BIN = Path(os.environ.get("TUTY_TEST_BIN", Path(__file__).resolve().parents[1] / "target/debug"))


def until(check, timeout=8):
    deadline = time.monotonic() + timeout
    while True:
        value = check()
        if value:
            return value
        if time.monotonic() >= deadline:
            raise AssertionError("readiness condition timed out")
        time.sleep(0.01)


class Wire:
    def __init__(self, path):
        self.socket = socket.socket(socket.AF_UNIX)
        self.socket.settimeout(8)
        self.socket.connect(str(path))
        self.server = self.request("hello", {"version": 11})["value"]["server"]

    def read(self, length):
        data = b""
        while len(data) < length:
            chunk = self.socket.recv(length - len(data))
            if not chunk:
                raise ConnectionError("server closed connection")
            data += chunk
        return data

    def request(self, operation, arguments=None):
        request = {"operation": operation}
        if arguments is not None:
            request["arguments"] = arguments
        data = json.dumps(request).encode()
        self.socket.sendall(struct.pack("!I", len(data)) + data)
        payload = self.read(struct.unpack("!I", self.read(4))[0])
        self.response_bytes = len(payload) + 4
        response = json.loads(payload)
        assert response["result"] != "error", response
        return response

    def close(self):
        self.socket.close()


class AppProcess(subprocess.Popen):
    """Own only the app and sessions created under a temporary test runtime."""

    def __init__(self, path, *, env=None, config=None, foreground=False, **kwargs):
        self.control = Path(path)
        root = self.control.parent
        self.driver = root / "driver.sock"
        self.driver.unlink(missing_ok=True)
        self.environment = dict(
            os.environ if env is None else env,
            TUTY_TEST_HIDDEN="1",
            TUTY_SETTINGS=str(root / "settings.toml"),
            GPUI_KIT_DRIVER="socket:" + str(self.driver),
            GPUI_KIT_DRIVER_FOREGROUND="1" if foreground else "0",
        )
        self.environment.pop("TUTY_CONFIG", None)
        if foreground:
            self.environment.pop("TUTY_TEST_HIDDEN", None)
        if config is not None:
            self.environment["TUTY_CONFIG"] = str(config)
        super().__init__([BIN / "tuty-app", "--socket", self.control, "--start-without-window"],
                         env=self.environment, **kwargs)
        apps[self.control] = self
        def ready():
            if self.poll() is not None:
                raise RuntimeError(f"Tuty exited before it bound {self.control}")
            try:
                wire = Wire(self.control)
            except OSError:
                return False
            wire.close()
            return True
        try:
            until(ready)
        except BaseException:
            if self.poll() is None:
                self.kill()
                self.wait(timeout=8)
            raise

    def terminate(self):
        # A native quit leaves sessions alive. End only this fixture's sessions
        # before tearing down its temporary directory, including after a crash.
        app = self
        if self.poll() is not None and (self.control.parent / "sessions").exists():
            app = AppProcess(self.control, env=self.environment)
        if app.poll() is None:
            wire = None
            try:
                def connect():
                    try:
                        return Wire(app.control)
                    except OSError:
                        return None
                wire = until(connect)
                for session in wire.request("list")["value"]:
                    if session["status"]["state"] == "running":
                        wire.request("terminate", {"id": session["id"]})
            finally:
                if wire is not None:
                    wire.close()
                subprocess.Popen.terminate(app)
                app.wait(timeout=8)


apps = {}


class Window:
    def __init__(self, root, session, foreground=False):
        self.path = root / "driver.sock"
        self.log = open(root / "gui.log", "a")
        control = root / "control.sock"
        self.process = apps.get(control)
        self.owns_process = self.process is None or self.process.poll() is not None
        if self.owns_process:
            self.process = AppProcess(control, foreground=foreground,
                                      stdout=self.log, stderr=subprocess.STDOUT)
        def connect():
            try:
                return Wire(control)
            except OSError:
                return None
        wire = until(connect)
        try:
            wire.request("open_window", {"session": session})
        finally:
            wire.close()
        try:
            def ready():
                if self.process.poll() is not None:
                    raise RuntimeError(f"Tuty quit before driver startup. See {root / 'gui.log'}")
                return self.path.exists()

            until(ready)
            self.socket = socket.socket(socket.AF_UNIX)
            self.socket.settimeout(10)
            self.socket.connect(str(self.path))
            self.file = self.socket.makefile("rwb", buffering=0)
            self.command("frame 3")
            # Driver text exercises GPUI's input handler, not a bypass to the PTY.
            self.command("wait 150")
        except BaseException:
            self.close(force=True)
            raise

    def command(self, command, *, allow_disconnect=False):
        self.file.write((command + "\n").encode())
        line = self.file.readline()
        if not line and allow_disconnect:
            return None
        result = json.loads(line)
        assert result["ok"], (command, result)
        return result

    def status(self):
        elements = self.command("find id:connection-status")["elements"]
        return elements[0]["value"] if elements else None

    def type(self, command):
        self.command("type delay=2 " + command)
        self.command("key enter")

    def close(self, force=False):
        if self.process.poll() is None:
            if self.owns_process and force:
                self.process.terminate()
            elif hasattr(self, "file"):
                self.command("key cmd-shift-w", allow_disconnect=True)
                until(lambda: not self.command("windows")["windows"])
        self.disconnect()

    def disconnect(self):
        if hasattr(self, "file"):
            self.file.close()
            del self.file
        if hasattr(self, "socket"):
            self.socket.close()
        self.log.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--trace", action="store_true", help="record an Instruments trace during live terminal output")
    options = parser.parse_args()
    root = Path(tempfile.mkdtemp(prefix="tuty-smoke-", dir="/tmp"))
    root.chmod(0o700)
    print(f"Native artifacts: {root}", flush=True)
    server_log = open(root / "server.log", "w")
    server = AppProcess(root / "control.sock", stdout=server_log, stderr=subprocess.STDOUT, foreground=options.trace)
    windows = []
    wire = None
    measurements = {}
    try:
        until((root / "control.sock").exists)
        wire = Wire(root / "control.sock")
        info = json.loads(subprocess.check_output([BIN / "tuty", "--socket", root / "control.sock", "session", "create", "--json", "--", "/bin/sh"], text=True))
        session, pid = info["id"], info["pid"]
        wire.request("attach", {"id": session})
        delays = []
        for n in range(10):
            marker = f"TUTY_INPUT_{n:02}"
            start = time.perf_counter()
            # Octal escapes keep the marker out of the echoed shell command.
            octal = "".join(f"\\{ord(c):03o}" for c in marker)
            wire.request("input", {"id": session, "input": {"Text": f"printf '{octal}\\n'\r"}})
            screen = until(lambda: screen_with(wire, session, marker))
            delays.append((time.perf_counter() - start) * 1000)
        measurements["pty_to_client"] = {
            "input_to_snapshot_median_ms": round(sorted(delays)[len(delays) // 2], 1),
            "input_to_snapshot_max_ms": round(max(delays), 1),
            "snapshot_bytes": wire.response_bytes,
            "columns": screen["size"]["columns"],
            "rows": screen["size"]["rows"],
        }
        wire.request("detach")
        window = Window(root, session)
        windows.append(window)
        window.type("printf '界 é UI_INPUT_OK\\n'; printf done > " + str(root / "typed"))
        until((root / "typed").exists)
        window.command("screenshot " + str(root / "shell.png"))
        window.command("resize 860 540")
        window.command("frame 3")
        window.type("seq 1 200")
        window.command("wait 150")
        window.command("scroll 200 200 0 10 line")
        window.command("screenshot " + str(root / "history.png"))
        window.command("scroll 200 200 0 -500 line")

        window.type("vim -Nu NONE -n")
        window.command("wait 150")
        window.command("screenshot " + str(root / "vim.png"))
        window.close(force=True)
        wire.request("attach", {"id": session})
        screen = wire.request("screen", {"id": session, "revision": None, "scroll_offset": 0})["value"]
        assert screen["modes"]["alternate_screen"]
        assert 90 <= screen["size"]["columns"] <= 110, screen["size"]
        assert 20 <= screen["size"]["rows"] <= 27, screen["size"]
        wire.request("detach")
        window = Window(root, session)
        windows.append(window)
        window.command("screenshot " + str(root / "vim-reattached.png"))
        window.command("key escape")
        window.type(":q!")

        # Wait for Vim to return the PTY to the shell before sending more text.
        window.close()
        wire.request("attach", {"id": session})
        until(lambda: not wire.request("screen", {"id": session, "revision": None, "scroll_offset": 0})["value"]["modes"]["alternate_screen"])
        wire.request("detach")

        htop = shutil.which("htop") or "/opt/homebrew/bin/htop"
        assert Path(htop).is_file(), "htop is required for the native smoke"
        # Keep unrelated process command lines out of both screenshots.
        top = json.loads(subprocess.check_output([
            BIN / "tuty", "--socket", root / "control.sock", "session", "create",
            "--json", "--", htop, "-p", str(pid),
        ], text=True))
        top_id = top["id"]
        wire.request("attach", {"id": top_id})
        until(lambda: wire.request("screen", {"id": top_id, "revision": None, "scroll_offset": 0})["value"]["modes"]["alternate_screen"])
        wire.request("detach")
        window = Window(root, top_id)
        windows.append(window)
        window.command("screenshot " + str(root / "htop-before.png"))
        window.close(force=True)
        window = Window(root, top_id)
        windows.append(window)
        window.command("screenshot " + str(root / "htop-reattached.png"))
        window.command("key q")
        until(lambda: any(s["id"] == top_id and s["status"]["state"] == "exited" for s in wire.request("list")["value"]))
        window.close()
        window = Window(root, session)
        windows.append(window)

        heartbeat = root / "heartbeat"
        child = root / "child.pid"
        program = "import os,time; from pathlib import Path; Path(%r).write_text(str(os.getpid()));\nfor i in range(1000):\n Path(%r).write_text(str(i)); print(i,flush=True); time.sleep(.05)" % (str(child), str(heartbeat))
        # Keep the command on one line while Python executes its escaped source.
        window.type("python3 -u -c " + shlex.quote("exec(" + repr(program) + ")"))
        before = until(lambda: int(heartbeat.read_text() or "0") if heartbeat.exists() else None)
        window.close(force=True)
        until(lambda: int(heartbeat.read_text() or "0") > before + 2)
        current = wire.request("list")["value"]
        assert next(s for s in current if s["id"] == session)["pid"] == pid
        window = Window(root, session, foreground=options.trace)
        windows.append(window)
        start = time.perf_counter()
        window.command("screenshot " + str(root / "build-reattached.png"))
        measurements["driver_screenshot_ms"] = round((time.perf_counter() - start) * 1000, 1)
        measurements["app_resources"] = sample_app(server.pid)
        if options.trace:
            measurements["instruments"] = capture_frames(root, window.process.pid)
        before = int(heartbeat.read_text())
        window.close()
        until(lambda: int(heartbeat.read_text() or "0") > before + 2)
        foreground_pid = int(child.read_text())
        wire.request("terminate", {"id": session})
        until(lambda: not process_exists(foreground_pid))
        wire.request("attach", {"id": session})
        final = wire.request("screen", {"id": session, "revision": None, "scroll_offset": 0})["value"]
        assert final["status"]["state"] == "exited"
        wire.request("detach")
        measurements["same_session"] = session
        measurements["same_shell_pid"] = pid
        measurements["foreground_terminated"] = foreground_pid

        # Both explicit activation and ordinary CLI commands share one app.
        assert len(own_servers(root / "control.sock")) == 1
        live = json.loads(subprocess.check_output([BIN / "tuty", "--socket", root / "control.sock",
                                                   "session", "create", "--json", "--", "/bin/sh"], text=True))
        wire.request("session_input", {"id": live["id"], "input": {"Text": "tuty_state=survived\r"}})
        until(lambda: "tuty_state=survived" in wire.request("session_text", {"id": live["id"], "scroll_offset": 0})["value"])
        wire.close()
        wire = None
        server.kill()
        server.wait(timeout=5)
        absent = subprocess.run([BIN / "tuty", "--socket", root / "control.sock", "tree"],
                                capture_output=True, text=True)
        assert absent.returncode and "Tuty is not running" in absent.stderr
        server = AppProcess(root / "control.sock", stdout=server_log, stderr=subprocess.STDOUT)
        def reconnect():
            try:
                return Wire(root / "control.sock")
            except OSError:
                return None
        wire = until(reconnect)
        same = next(item for item in wire.request("list")["value"] if item["id"] == live["id"])
        assert same["pid"] == live["pid"]
        wire.request("session_input", {"id": live["id"], "input": {"Text": "printf 'STATE_%s\\n' \"$tuty_state\"\r"}})
        until(lambda: "STATE_survived" in wire.request("session_text", {"id": live["id"], "scroll_offset": 0})["value"])
        measurements["app_replacement_preserved_shell"] = True
        window = Window(root, live["id"])
        windows.append(window)
        until(lambda: window.status() == "Terminal")
        original, = window.command("windows")["windows"]
        window.command(f"target {original['id']}")
        before = {item["id"] for item in wire.request("list")["value"]}
        window.command("click id:new")
        other = until(lambda: next((item["id"] for item in wire.request("list")["value"]
                                    if item["id"] not in before), None))
        until(lambda: len(window.command("windows")["windows"]) == 2)
        for _ in range(2):
            subprocess.run([BIN / "tuty", "--socket", root / "control.sock",
                            "open", "--session", live["id"]], check=True, capture_output=True, timeout=6)
        window.type("printf 'ORIGINAL_%s\\n' ONLY")
        until(lambda: "ORIGINAL_ONLY" in wire.request(
            "session_text", {"id": live["id"], "scroll_offset": 0})["value"])
        assert "ORIGINAL_ONLY" not in wire.request(
            "session_text", {"id": other, "scroll_offset": 0})["value"]
        assert len(window.command("windows")["windows"]) == 2
        measurements["dedicated_window_keeps_original_input_target"] = True

        # A detached application must close the invoking CLI's capture pipes.
        cold = root / "activation"
        cold.mkdir(mode=0o700)
        pid_file = cold / "app.pid"
        launcher = cold / "launcher"
        launcher.write_text(f"#!/bin/sh\nprintf '%s' \"$$\" > {shlex.quote(str(pid_file))}\n"
                            f"exec {shlex.quote(str(BIN / 'tuty-app'))} \"$@\"\n")
        launcher.chmod(0o700)
        try:
            result = subprocess.run(
                [BIN / "tuty", "--socket", cold / "control.sock", "open", "--session",
                 "11111111-1111-4111-8111-111111111111"],
                env=dict(os.environ, TUTY_APP_BIN=str(launcher), TUTY_TEST_HIDDEN="1",
                         TUTY_SETTINGS=str(cold / "settings.toml")),
                capture_output=True, text=True, timeout=8,
            )
            assert result.returncode and "unknown session" in result.stderr.lower(), result.stderr
        finally:
            if pid_file.exists():
                os.kill(int(pid_file.read_text()), signal.SIGTERM)
        measurements["cold_cli_capture_reached_eof"] = True

        (root / "results.json").write_text(json.dumps(measurements, indent=2) + "\n")
        print(json.dumps({"passed": True, "artifacts": str(root), **measurements}, indent=2))
    finally:
        if wire:
            wire.close()
        server.terminate()
        server_log.close()


def capture_frames(root, pid):
    trace = root / "terminal.trace"
    table = root / "instruments-toc.xml"
    log = root / "instruments.log"
    with log.open("w") as output:
        subprocess.run(
            ["xcrun", "xctrace", "record", "--no-prompt", "--template", "Metal System Trace",
             "--attach", str(pid), "--time-limit", "5s", "--output", trace],
            stdout=output, stderr=subprocess.STDOUT, check=True, timeout=30,
        )
    subprocess.run(
        ["xcrun", "xctrace", "export", "--input", trace, "--toc", "--output", table],
        check=True, timeout=20,
    )
    requests = root / "present-requests.xml"
    subprocess.run(
        ["xcrun", "xctrace", "export", "--input", trace, "--xpath",
         '/trace-toc/run/data/table[@schema="ca-client-present-request"]', "--output", requests],
        check=True, timeout=30,
    )
    samples = presentation_requests(requests, pid)
    intervals = [(b - a) / 1_000_000 for a, b in zip(samples, samples[1:])]
    return {
        "trace": str(trace), "tables": str(table), "present_requests": len(samples),
        "present_request_interval_median_ms": round(statistics.median(intervals), 2) if intervals else None,
        "present_request_interval_max_ms": round(max(intervals), 2) if intervals else None,
    }


def presentation_requests(path, pid):
    root = ElementTree.parse(path)
    processes = {node.get("id") for node in root.findall(".//process")
                 if node.findtext("pid") == str(pid) and node.get("id")}
    timestamps = {node.get("id"): int(node.text) for node in root.findall(".//start-time")
                  if node.get("id") and node.text}
    samples = []
    for row in root.findall(".//row"):
        if row[-1].tag != "process" or (row[-1].get("ref") or row[-1].get("id")) not in processes:
            continue
        timestamp = row[0]
        if timestamp.text:
            samples.append(int(timestamp.text))
        elif timestamp.get("ref") in timestamps:
            samples.append(timestamps[timestamp.get("ref")])
    return sorted(set(samples))


def screen_with(wire, session, marker):
    screen = wire.request("screen", {"id": session, "revision": None, "scroll_offset": 0})["value"]
    return screen if marker in "".join(cell["text"] for cell in screen["cells"]) else None


def sample_app(pid):
    cpu, rss = subprocess.check_output(
        ["ps", "-p", str(pid), "-o", "%cpu=,rss="], text=True,
    ).split()
    return {"cpu_percent": float(cpu), "rss_kib": int(rss)}


def process_exists(pid):
    try:
        os.kill(pid, 0)
        return True
    except ProcessLookupError:
        return False


def own_servers(path):
    result = []
    for line in subprocess.check_output(["ps", "-axo", "pid=,command="], text=True).splitlines():
        fields = line.strip().split(None, 1)
        if len(fields) == 2 and fields[1] == str(BIN / "tuty-app") + " --socket " + str(path) + " --start-without-window":
            result.append(int(fields[0]))
    return result


if __name__ == "__main__":
    main()
