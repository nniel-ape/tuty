#!/bin/sh
set -eu

cd "$(dirname "$0")/.."
artifacts=$(mktemp)
trap 'rm -f "$artifacts"' EXIT
cargo build --workspace --locked --message-format=json-render-diagnostics > "$artifacts"
target_dir=$(cargo metadata --locked --no-deps --format-version 1 | python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')
bundle="$target_dir/Tuty.app"
python3 - "$artifacts" "$bundle" <<'PY'
import json
import os
from pathlib import Path
import shutil
import sys
import tempfile

artifacts, bundle = map(Path, sys.argv[1:])
executables = {name: set() for name in ("tuty-app", "tuty-server", "tuty")}
for line in artifacts.read_text().splitlines():
    event = json.loads(line)
    if event["reason"] == "compiler-artifact" and event.get("executable"):
        name = event["target"]["name"]
        if name in executables and event["target"]["kind"] == ["bin"]:
            executables[name].add(event["executable"])

for name, paths in executables.items():
    if len(paths) != 1:
        sys.exit(f"Expected one executable from this build for {name}, got {len(paths)}")
macos = bundle / "Contents" / "MacOS"
macos.mkdir(parents=True, exist_ok=True)
for name, paths in executables.items():
    with tempfile.TemporaryDirectory(dir=macos, prefix=f".{name}.") as staging:
        staged = Path(staging) / name
        shutil.copy2(paths.pop(), staged)
        os.replace(staged, macos / name)
PY
cp scripts/Tuty-Info.plist "$bundle/Contents/Info.plist"
plutil -lint "$bundle/Contents/Info.plist"
printf '%s\n' "$bundle"
