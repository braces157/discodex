# Usage analytics CLI

The headless usage CLI reports normalized token totals, cache savings, API cost estimates, per-project rollups, and top sessions across selectable time windows in human-readable text or machine-readable JSON.

## Sub-features

- `stats-overview-text` prints the human-readable usage summary for a period.
- `stats-overview-json` prints valid JSON with period, token counts, request count, cost estimate, projects, and top sessions.
- `stats-projects-json` returns per-project rollups including the seeded `discodex-verify-fixture` project.
- `stats-sessions-json` returns per-session summaries including model and request count.
- `stats-periods` honors `--period 24h`, `--period 7d`, `--period 30d`, and `--period all`.

## How to get to it (user POV)

- Run `discodex --stats [--period 24h|7d|30d|all] [--json]` in a terminal.
- Run `discodex --projects [--period 24h|7d|30d|all] [--json]` in a terminal.
- Run `discodex --sessions [--period 24h|7d|30d|all] [--json]` in a terminal.

## Driving it with control-discodex.py

Preconditions:

- `launch` completed and `doctor --run-dir $RUN_DIR` returned `"healthy": true`.
- `launch` seeded `$RUN_DIR\fixtures\codex\sessions\rollout-verify-fixture.jsonl` for project `discodex-verify-fixture` with `12000` input tokens (`4000` cached) and `1500` output tokens.

- **Overview text.** Run `python .agents/skills/verify/scripts/control-discodex.py cli --run-dir $RUN_DIR --save usage-cli/overview-7d.json -- --stats --period 7d`. Exit code is `0`; stdout starts with `Discodex usage (7d)` and prints `Tokens:`, `Calls:`, `Est. API Cost:`, and `Projects:`.
- **Overview JSON.** Run `python .agents/skills/verify/scripts/control-discodex.py cli --run-dir $RUN_DIR --save usage-cli/overview-24h-json.json -- --stats --period 24h --json`. Exit code is `0`; stdout parses as JSON with `"period": "24h"`, `"total_input_tokens" >= 12000`, `"total_output_tokens" >= 1500`, and `"total_requests" >= 1`.
- **Projects JSON.** Run `python .agents/skills/verify/scripts/control-discodex.py cli --run-dir $RUN_DIR --save usage-cli/projects-json.json -- --projects --period 7d --json`. Exit code is `0`; stdout parses as a JSON array containing an entry with `"project": "discodex-verify-fixture"`.
- **Sessions JSON.** Run `python .agents/skills/verify/scripts/control-discodex.py cli --run-dir $RUN_DIR --save usage-cli/sessions-json.json -- --sessions --period 7d --json`. Exit code is `0`; stdout parses as a JSON array containing an entry with `"project": "discodex-verify-fixture"` and `"provider": "codex"`.

## Gotchas

- `dirs::home_dir()` on Windows uses `FOLDERID_Profile`, not `USERPROFILE`. Only `CODEX_HOME`, `CLAUDE_CONFIG_DIR`, and `DSH_HOME` are redirected to `$RUN_DIR\fixtures\*`, so other locally installed providers on the host may contribute additional rows to totals. Assert `>=` on aggregate totals and match `"discodex-verify-fixture"` by project name.
- Passing `--projects` or `--sessions` **without** `--stats` or `--json` launches the GPUI Usage Dashboard window instead of printing CLI output. Always include `--json` or `--stats` for headless CLI runs.
- First scan writes `usage-cache.json` and `discodex.db` inside `$RUN_DIR\appdata\Discodex\`, which `cleanup` removes automatically.
