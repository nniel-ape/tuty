#!/bin/sh
set -eu

cd "$(dirname "$0")/.."
target_dir=$(cargo metadata --locked --no-deps --format-version 1 | python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')
python3 - "$target_dir" <<'PYCODE'
from pathlib import Path
import sys

target = Path(sys.argv[1]).resolve()
installed = Path("/Applications/Tuty.app")


def same_directory(path, other):
    try:
        return path.samefile(other)
    except FileNotFoundError:
        return False


if same_directory(target, installed.parent) or any(
    same_directory(path, installed)
    or (path.name.casefold() == installed.name.casefold()
        and same_directory(path.parent, installed.parent))
    for path in (target, *target.parents)
):
    sys.exit("Cargo target directory overlaps /Applications/Tuty.app. "
             "Choose a separate CARGO_TARGET_DIR and retry.")
PYCODE
artifacts=$(mktemp)
trap 'rm -f "$artifacts"' EXIT
cargo build --workspace --release --locked --message-format=json-render-diagnostics > "$artifacts"
bundle="$target_dir/Tuty.app"
python3 - "$artifacts" "$bundle" "$PWD/scripts/Tuty-Info.plist" <<'PYCODE'
import json
import os
from pathlib import Path
import shutil
import sys
import tempfile

artifacts, bundle, plist = map(Path, sys.argv[1:])
executables = {name: set() for name in ("tuty-app", "tuty-session", "tuty")}
for line in artifacts.read_text().splitlines():
    event = json.loads(line)
    if event.get("reason") == "compiler-artifact" and event.get("executable"):
        name = event["target"]["name"]
        if name in executables and event["target"]["kind"] == ["bin"]:
            executables[name].add(Path(event["executable"]))
for name, paths in executables.items():
    if len(paths) != 1:
        sys.exit(f"Expected one executable from this build for {name}, got {len(paths)}")

with tempfile.TemporaryDirectory(dir=bundle.parent, prefix=".tuty-bundle-") as directory:
    staging = Path(directory) / bundle.name
    macos = staging / "Contents" / "MacOS"
    macos.mkdir(parents=True)
    for name, paths in executables.items():
        shutil.copy2(paths.pop(), macos / name)
    shutil.copy2(plist, staging / "Contents" / "Info.plist")
    resources = staging / "Contents" / "Resources"
    resources.mkdir()
    shutil.copy2("crates/tuty-app/assets/Plum.icns", resources)
    backup = Path(directory) / "previous.app"
    if bundle.exists():
        os.rename(bundle, backup)
    try:
        os.rename(staging, bundle)
    except OSError:
        if backup.exists():
            os.rename(backup, bundle)
        raise
PYCODE
plutil -lint "$bundle/Contents/Info.plist"
printf '%s\n' "$bundle"
