#!/bin/sh
# Run the terminal verification suite in a logged-in macOS desktop session.
set -eu

cd "$(dirname "$0")/.."
case "${1-}" in
    "") ;;
    --trace) ;;
    *) printf 'Usage: %s [--trace]\n' "$0" >&2; exit 2 ;;
esac
if [ "$#" -gt 1 ]; then
    printf 'Usage: %s [--trace]\n' "$0" >&2
    exit 2
fi

make verify
cargo build --workspace --locked --features tuty-app/ui-driver
python3 -B scripts/smoke.py "$@"
python3 -B scripts/terminal_interactive.py
python3 -B scripts/terminal_load.py
python3 -B scripts/workspace_smoke.py
python3 -B scripts/auxiliary_smoke.py
python3 -B scripts/extension_bar_smoke.py
python3 -B scripts/dashboard_smoke.py
python3 -B scripts/project_config_smoke.py
python3 -B scripts/interaction_smoke.py
python3 -B scripts/automation_smoke.py
python3 -B scripts/commands_smoke.py
