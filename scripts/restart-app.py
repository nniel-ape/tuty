"""Install or restart the macOS app, leaving PTY helpers alone."""
import argparse
import ctypes
import json
import os
from pathlib import Path
import plistlib
import shutil
import socket
import stat
import subprocess
import sys
import tempfile
import time
from xml.parsers.expat import ExpatError


INSTALLED_BUNDLE = Path("/Applications/Tuty.app")


def owner(path):
    with socket.socket(socket.AF_UNIX) as client:
        client.settimeout(2)
        try:
            client.connect(str(path))
        except (FileNotFoundError, ConnectionRefusedError):
            return None
        # Darwin sys/un.h: SOL_LOCAL, LOCAL_PEERPID.
        return client.getsockopt(0, 0x002)


def built_bundle():
    metadata = subprocess.check_output(["cargo", "metadata", "--locked", "--no-deps",
                                        "--format-version", "1"])
    return Path(json.loads(metadata)["target_directory"]) / "Tuty.app"


def quit_gui(path):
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
    return pid


def executable_path(pid):
    # libproc.h and sys/proc_info.h define proc_pidpath and its maximum buffer size.
    proc_pidpath = ctypes.CDLL(None, use_errno=True).proc_pidpath
    proc_pidpath.argtypes = [ctypes.c_int, ctypes.c_void_p, ctypes.c_uint32]
    proc_pidpath.restype = ctypes.c_int
    buffer = ctypes.create_string_buffer(4096)
    if proc_pidpath(pid, buffer, len(buffer)) <= 0:
        code = ctypes.get_errno()
        raise OSError(code, os.strerror(code))
    return Path(os.fsdecode(buffer.value))


def launch_gui(bundle, path, previous_pid, *, verify_executable=False):
    launch = ["open", "-n"]
    for key in ("TUTY_SETTINGS", "TUTY_CONFIG"):
        if key in os.environ:
            launch.extend(["--env", f"{key}={os.environ[key]}"])
    subprocess.run([*launch, bundle, "--args", "--socket", path], check=True)
    deadline = time.monotonic() + 15
    while time.monotonic() < deadline:
        current = owner(path)
        if current and current != previous_pid:
            if verify_executable:
                try:
                    executable = executable_path(current)
                except ProcessLookupError:
                    continue
                except OSError as error:
                    raise SystemExit(f"Cannot verify Tuty process {current} on {path}: {error}") from error
                expected = bundle / "Contents/MacOS/tuty-app"
                if executable.resolve() != expected.resolve():
                    raise SystemExit(f"Socket {path} is owned by {executable} ({current}). "
                                     f"Quit that GUI or select another TUTY_SOCKET, then retry.")
            print(f"Tuty started ({current})")
            return
        time.sleep(0.1)
    raise SystemExit(f"Tuty did not start on {path}")


def bundle_identity(bundle):
    """Recognize an existing Tuty bundle without following its metadata symlinks."""
    try:
        identity = bundle.lstat()
    except FileNotFoundError:
        return None

    contents = bundle / "Contents"
    info_path = contents / "Info.plist"
    if (stat.S_ISDIR(identity.st_mode) and not contents.is_symlink()
            and not info_path.is_symlink() and info_path.is_file()):
        try:
            with info_path.open("rb") as info_file:
                info = plistlib.load(info_file)
        except (plistlib.InvalidFileException, ExpatError, ValueError):
            info = None
        if (isinstance(info, dict) and info.get("CFBundleIdentifier") == "app.tuty.desktop"
                and info.get("CFBundleExecutable") == "tuty-app"
                and info.get("CFBundlePackageType") == "APPL"):
            return identity.st_dev, identity.st_ino
    raise SystemExit(f"Expected a Tuty app bundle at {bundle}. Move the existing item aside and retry.")


def validate_build(bundle):
    if bundle_identity(bundle) is None:
        raise SystemExit(f"Tuty app bundle is missing at {bundle}. Run make app and retry.")
    macos = bundle / "Contents/MacOS"
    resources = bundle / "Contents/Resources"
    for folder in (macos, resources):
        if folder.is_symlink() or not folder.is_dir():
            raise SystemExit(f"Expected a bundle directory at {folder}. Run make app and retry.")
    for name in ("tuty-app", "tuty-session", "tuty"):
        binary = macos / name
        if binary.is_symlink() or not binary.is_file() or not os.access(binary, os.X_OK):
            raise SystemExit(f"Expected an executable at {binary}. Run make app and retry.")
    icon = resources / "Plum.icns"
    if icon.is_symlink() or not icon.is_file():
        raise SystemExit(f"Expected a bundle icon at {icon}. Run make app and retry.")


def publish_bundle(staged, destination, replace):
    # Darwin renamex_np exchanges two bundles atomically, or requires an absent destination.
    rename_swap = 0x02
    rename_excl = 0x04
    rename = ctypes.CDLL(None, use_errno=True).renamex_np
    rename.argtypes = [ctypes.c_char_p, ctypes.c_char_p, ctypes.c_uint]
    rename.restype = ctypes.c_int
    if rename(os.fsencode(staged), os.fsencode(destination), rename_swap if replace else rename_excl):
        code = ctypes.get_errno()
        raise OSError(code, os.strerror(code), str(destination))


def install_bundle(source, destination, socket_path):
    directory = None
    try:
        if destination.parent.is_symlink():
            raise SystemExit(f"Installation directory {destination.parent} is a symlink.")
        previous = bundle_identity(destination)
        if source.resolve() == destination.resolve():
            raise SystemExit("Build Tuty in a separate Cargo target directory and retry.")
        validate_build(source)
        directory = Path(tempfile.mkdtemp(dir=destination.parent, prefix=".tuty-install-"))
        staged = directory / destination.name
        shutil.copytree(source, staged, symlinks=True)
        validate_build(staged)
        pid = quit_gui(socket_path)
        if bundle_identity(destination) != previous:
            raise SystemExit(f"{destination} changed during installation. Check the bundle and retry.")
        publish_bundle(staged, destination, replace=previous is not None)
    except PermissionError as error:
        raise SystemExit(f"Cannot install {destination}: {error}. "
                         f"Use an account with permission to write to {destination.parent} "
                         "and replace the existing bundle.") from error
    except OSError as error:
        raise SystemExit(f"Cannot install {destination}: {error}") from error
    finally:
        if directory is not None:
            try:
                shutil.rmtree(directory)
            except OSError as error:
                print(f"Could not remove installation staging directory {directory}: {error}",
                      file=sys.stderr)
    return pid


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--install", action="store_true", help=f"Install to {INSTALLED_BUNDLE}")
    args = parser.parse_args()
    bundle = built_bundle()
    default = Path.home() / "Library/Application Support/Tuty/local-v2/control.sock"
    path = Path(os.environ.get("TUTY_SOCKET", default)).absolute()
    if args.install:
        pid = install_bundle(bundle, INSTALLED_BUNDLE, path)
        bundle = INSTALLED_BUNDLE
    else:
        pid = quit_gui(path)
    launch_gui(bundle, path, pid, verify_executable=args.install)


if __name__ == "__main__":
    main()
