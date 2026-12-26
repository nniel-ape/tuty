#!/bin/sh
# The public entry point and Make targets share the same driver and suites.
set -eu
cd "$(dirname "$0")/.."
case "$#:${1-}" in
    0:) exec make verify-all ;;
    1:--trace) exec make verify-all VERIFY_TRACE=--trace ;;
    1:verify-ui|1:verify-integration|1:verify-load) ;;
    *) printf 'Usage: %s [--trace]\n' "$0" >&2; exit 2 ;;
esac

require() {
    command -v "$1" >/dev/null || {
        printf 'Missing %s on PATH. See docs/terminal-prototype.md\n' "$1" >&2
        exit 1
    }
}

# Keep the driver's private sockets and per-test settings, but also isolate
# implicit shell, theme and agent config and discard inherited session IDs.
require python3
driver=$(cargo metadata --locked --no-deps --format-version 1 | python3 -IB -c '
import json, sys
print(json.load(sys.stdin)["target_directory"] + "/debug")')
home=$(mktemp -d /tmp/tuty-verify.XXXXXXXX)
trap 'rm -rf "$home"' EXIT
trap 'exit 1' HUP INT TERM
isolated() {
    env -i TUTY_TEST_BIN="$driver" HOME="$home" PATH="$PATH" LANG=en_US.UTF-8 SHELL=/bin/zsh \
        TUTY_TEST_DARK_THEME="${TUTY_TEST_DARK_THEME-}" "$@"
}
run() {
    script=$1
    shift
    printf '\n==> scripts/%s.py\n' "$script"
    isolated python3 -B "scripts/$script.py" "$@"
}

isolated python3 -B -c 'import sys
if sys.version_info < (3, 11) or not __debug__:
    sys.exit("Verification requires Python 3.11+ with assertions enabled")'

case "$1" in
    verify-ui)
        if [ -n "${TUTY_TEST_DARK_THEME-}" ]; then
            mkdir -p "$home/Library/Application Support/Zed/extensions"
            ln -s "$HOME/Library/Application Support/Zed/extensions/installed" \
                "$home/Library/Application Support/Zed/extensions/installed"
        fi
        for test in workspace auxiliary extension_bar dashboard project_config interaction \
                    multiselect undo splits layouts titles navigation new_tab terminal_links \
                    terminal_find preferences sidebar_width usage_limits inbox; do
            run "${test}_smoke"
        done
        ;;
    verify-integration)
        require vim
        require htop
        require codex
        if isolated python3 -B -c 'from websockets.sync.client import unix_connect' 2>/dev/null; then
            set -- python3
        else
            require uv
            set -- "UV_CACHE_DIR=$(uv cache dir)" "UV_PYTHON_INSTALL_DIR=$(uv python dir)" \
                uv run --offline --no-python-downloads --no-project --with websockets python
            isolated "$@" -B -c 'from websockets.sync.client import unix_connect
import platform
print("Offline Codex goal fixture uses Python", platform.python_version())' || {
                echo "Need websockets.sync.client in python3 or the offline uv cache." >&2
                exit 1
            }
        fi
        if [ "${VERIFY_TRACE-}" = --trace ]; then
            run smoke --trace
        else
            run smoke
        fi
        run recovery_smoke
        run automation_smoke
        run commands_smoke
        run peer_launch_smoke
        run codex_status_smoke
        run codex_mail_smoke
        echo '==> scripts/codex_goal_smoke.py'
        isolated "$@" -B scripts/codex_goal_smoke.py
        ;;
    verify-load)
        run terminal_interactive
        run terminal_load
        run terminal_responsiveness --check
        ;;
esac
