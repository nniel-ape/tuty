"""Restart the macOS app owning this workspace socket, leaving PTY helpers alone."""
import json
import os
from pathlib import Path
import socket
import subprocess
import time


def owner(path):
    with socket.socket(socket.AF_UNIX) as client:
        client.settimeout(2)
        try:
            client.connect(str(path))
        except (FileNotFoundError, ConnectionRefusedError):
            return None
        # Darwin sys/un.h: SOL_LOCAL, LOCAL_PEERPID.
        return client.getsockopt(0, 0x002)


def main():
    metadata = subprocess.check_output(["cargo", "metadata", "--locked", "--no-deps",
                                        "--format-version", "1"])
    bundle = Path(json.loads(metadata)["target_directory"]) / "Tuty.app"
    default = Path.home() / "Library/Application Support/Tuty/local-v2/control.sock"
    path = Path(os.environ.get("TUTY_SOCKET", default)).absolute()
    pid = owner(path)
    if pid:
        print(f"Waiting for Tuty ({pid}) to quit. Check for unsaved edits.", flush=True)
        subprocess.run(["osascript", "-l", "JavaScript", "-e", """
            function run(argv) {
                ObjC.import('AppKit')
                const app = $.NSRunningApplication.runningApplicationWithProcessIdentifier(Number(argv[0]))
                if (ObjC.unwrap(app.executableURL.lastPathComponent) !== 'tuty-app')
                    throw Error('The socket owner is not Tuty')
                if (!app.terminate) throw Error('Could not request quit')
            }
        """, str(pid)], check=True)
        deadline = time.monotonic() + 60
        while True:
            try:
                os.kill(pid, 0)  # Check for exit without sending a signal.
            except ProcessLookupError:
                break
            if time.monotonic() >= deadline:
                raise SystemExit("Quit canceled or timed out")
            time.sleep(0.1)
    launch = ["open", "-n"]
    for key in ("TUTY_SETTINGS", "TUTY_CONFIG"):
        if key in os.environ:
            launch.extend(["--env", f"{key}={os.environ[key]}"])
    subprocess.run([*launch, bundle, "--args", "--socket", path], check=True)
    deadline = time.monotonic() + 15
    while time.monotonic() < deadline:
        current = owner(path)
        if current and current != pid:
            print(f"Tuty started ({current})")
            return
        time.sleep(0.1)
    raise SystemExit(f"Tuty did not start on {path}")


if __name__ == "__main__":
    main()
