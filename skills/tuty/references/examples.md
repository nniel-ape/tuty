# Recipes

Use the variables from [the entry point](../SKILL.md). Each snippet assumes a verified target.

## Run tests without taking focus

```sh
caller=$("$tuty" session current) || exit 1
tests=$("$tuty" session new --after "$caller" --no-select --cwd "$PWD" --name Tests -- cargo test)
"$tuty" session wait --id "$tests" --exit --timeout 120 --json
"$tuty" session text "$tests" --lines 30
```

Check the process result. A timeout does not stop the job.

## Launch a background pair

Use separate commands with trusted executable paths and arguments. Save the left ID even if the second launch fails.

```sh
caller=$("$tuty" session current) || exit 1
left=$("$tuty" session new --after "$caller" --no-select --cwd "$PWD" -- "$left_program") || exit 1
right=$("$tuty" session split launch --target "$left" -- "$right_program") || exit 1
```

The split preserves the current selection even if the user moved elsewhere. Verify both IDs with `"$agent" list` before sending mail. If the second launch times out, [check both panes and their PIDs](troubleshooting.md) before retrying.

## Move a whole split tab and retain both addresses

```sh
"$tuty" session move --target "$source_session" "$destination_workspace"
"$agent" list
```

Verify both IDs moved together. To hide the extra pane temporarily use `session split visibility off --target ID`.

## Coordinate two independent reviews

```sh
"$agent" launch Architecture
"$agent" launch Regression
```

Bind each returned session ID to its role. From a plain coordinator, send both requests before collecting replies.

```sh
coordinator=$("$tuty" session current) || exit 1
"$tuty" msg send --as "$coordinator" --to "$architecture" --json 'A/1 Check ownership changes read-only. Send evidence via tuty_mail.send with A/1.'
"$tuty" msg send --as "$coordinator" --to "$regression" --json 'R/1 Inspect regression coverage read-only. Send gaps via tuty_mail.send with R/1.'
"$tuty" msg read --as "$coordinator" --wait --timeout 30 --json
```

After processing each relevant letter acknowledge its ID. Collect remaining replies and use the original address for follow-up. For automatic delivery use [the adapter workflow](agents.md).
