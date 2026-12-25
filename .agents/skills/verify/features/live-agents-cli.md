# Live agents CLI

The headless live-agents CLI prints currently active AI coding agents (provider, project, phase, activity, and step checklist progress) and recently completed runs from the local live snapshot.

## Sub-features

- `live-text` renders active agents and step checklist markers (`[x]`, `[>]`, `[ ]`) in plain text.
- `live-json` outputs the full `LiveAgentSnapshot` JSON including `active` and `recent_completed`.
- `live-empty` returns `0 active` cleanly when `live-agents.json` is absent.

## How to get to it (user POV)

- Run `discodex --stats --live` in a terminal for human-readable output.
- Run `discodex --live --json` in a terminal for JSON output.
- Open the `Live` tab in the GPUI Usage Dashboard (`discodex --live` or tray click -> `Live`).

## Driving it with control-discodex.py

Preconditions:

- `launch` completed and `doctor --run-dir $RUN_DIR` returned `"healthy": true`.
- `launch` seeded `$RUN_DIR\appdata\Discodex\live-agents.json` with one active `Codex` agent on `discodex-verify-fixture` (3 steps: done, in_progress, pending) and one recent completed `Claude Code` run.

- **Live text.** Run `python .agents/skills/verify/scripts/control-discodex.py cli --run-dir $RUN_DIR --save live-cli/live-text.json -- --stats --live`. Exit code is `0`; stdout contains `Discodex live agents (1 active)`, `Codex | discodex-verify-fixture | Running tools`, `[x] Build release binary`, `[>] Run isolated checks`, and `[ ] Capture proof artifacts`.
- **Live JSON.** Run `python .agents/skills/verify/scripts/control-discodex.py cli --run-dir $RUN_DIR --save live-cli/live-json.json -- --live --json`. Exit code is `0`; stdout parses as JSON with `active[0].project == "discodex-verify-fixture"`, `active[0].steps` length `3`, and `recent_completed[0].provider_slug == "claude-code"`.

## Gotchas

- Running `discodex --live` **without** `--stats` or `--json` opens the GPUI Usage Dashboard on the Live tab instead of printing CLI output.
- A corrupt `live-agents.json` intentionally returns a non-zero exit code rather than silently showing `0 active`.
- Active agents in the GPUI window auto-clear after 1 second if no tray daemon (`Local\Discodex.SingleInstance`) is running; the headless CLI reads `live-agents.json` directly without requiring the tray daemon.
