#!/bin/bash
set -euo pipefail

if [[ $# -eq 0 ]]; then
    set -- --uncommitted
elif [[ $# -ne 2 || ( $1 != --commit && $1 != --base ) || -z ${2-} ]]; then
    printf 'Usage: %s [--commit SHA | --base BRANCH]\n' "$0" >&2
    exit 2
fi

: "${AGTERM_SESSION_ID:?Run this from the Tuty session in AGTerm}"
: "${AGTERM_SOCKET:?AGTerm did not provide its control socket}"

repo=$(git rev-parse --show-toplevel)
codex=$(type -P codex)
run_dir=$(mktemp -d /tmp/tuty-review.XXXXXXXX)
trap 'rm -f -- "$run_dir/review.md"; rmdir -- "$run_dir"' EXIT
report="$run_dir/review.md"

# AGTerm runs the overlay command through a shell with the GUI's PATH.
printf -v review_command '%q ' "$codex" exec --sandbox read-only \
    -c 'model_reasoning_effort="xhigh"' -c 'review_model="gpt-6.2-astra"' \
    --output-last-message "$report" review --model gpt-6.2-astra "$@"

target=(--target "$AGTERM_SESSION_ID" --socket "$AGTERM_SOCKET")
agtermctl session split on --axis vertical "${target[@]}" >/dev/null
agtermctl session overlay open "$review_command" --pane right --cwd "$repo" \
    --block "${target[@]}" >/dev/null

if [[ ! -s $report ]]; then
    printf 'Astra exited without producing a review report.\n' >&2
    exit 1
fi
cat "$report"
