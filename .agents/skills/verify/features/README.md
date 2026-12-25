# Discodex verification map

This directory is the maintained source for verifying the user-facing behavior of Discodex. Read this index before driving the app, then follow the matching feature file as the recipe.

## Baseline preconditions

- Build and stage Discodex with `python .agents/skills/verify/scripts/control-discodex.py launch --run-dir $RUN_DIR --evidence-dir $EVIDENCE_DIR --build` (omit `--build` if `target\release\discodex.exe` is already fresh).
- Keep `$EVIDENCE_DIR` outside `$RUN_DIR` so `cleanup` deletes scratch state without deleting proof artifacts.
- Run `python .agents/skills/verify/scripts/control-discodex.py doctor --run-dir $RUN_DIR` and require `"healthy": true`.
- Never kill, replace, or drive a tray instance (`Local\Discodex.SingleInstance`) or GPUI window not started by this verification run.

## Driving conventions

- Start every recipe from the baseline isolated `APPDATA` seeded by `launch` (`enabled = false`, `foreground_detection = false`, `start_with_windows = false`, seeded `live-agents.json`, and seeded Codex session fixture `discodex-verify-fixture`).
- Run CLI actions through `python .agents/skills/verify/scripts/control-discodex.py cli --run-dir $RUN_DIR [--save <rel-path>] -- <args...>`.
- Run GPUI window actions through `open-window`, `screenshot`, and `close-window` on `control-discodex.py`. Always pass `--pin` when opening popup windows (`--usage`, `--presence`) so focus loss does not auto-close them before capture.
- Treat every command and flag as literal.
- Run `cleanup` after every run — including failed iterations — and confirm proof artifacts still exist in `$EVIDENCE_DIR`.

## Proof and skip reporting

- Capture the user action and the resulting state, not only the final output.
- CLI proof includes the command, stdout, stderr, and exit code (saved automatically by `cli --save`).
- Mutation proof (such as editing `config.toml` privacy or presence priority settings) includes a read-only second view (such as `--diagnostics`) confirming the effective behavior.
- UI proof includes a non-empty PNG screenshot captured via `screenshot --save` with visible Discodex UI content.
- Report any unreachable entry point (for example, an already-occupied GPUI window mutex or a running tray daemon) with the attempted check and unmet precondition. Do not claim a skipped entry point was verified through another path.

## Feature entry contract

Each feature file starts with an H1 title and one paragraph describing the user-visible behavior. It then uses exactly four H2 sections in this order:

1. `Sub-features` lists short IDs with one line for each behavior.
2. `How to get to it (user POV)` lists every user entry point.
3. `Driving it with control-discodex.py` starts with `Preconditions:` and uses labeled bullets that pair each user action with an exact command and observable result.
4. `Gotchas` lists traps that can waste or invalidate a verification run.

## Features

- [Diagnostics and privacy](./diagnostics-and-privacy.md) covers standalone `--diagnostics`, privacy flag reflection (`show_project_names`, `show_file_names`, `share_reasoning`), and release parent-console stdout attachment.
- [Usage analytics CLI](./usage-analytics-cli.md) covers headless `--stats`, `--projects`, and `--sessions` across `--period 24h|7d|30d|all` in text and `--json` formats.
- [Live agents CLI](./live-agents-cli.md) covers headless `--live` and `--live --json` for active agents, phases, step checklists, and recent completions.
- [Usage dashboard and workbench](./usage-dashboard-and-workbench.md) covers the native GPUI Usage popup (`--usage --pin`, `--usage --wide --pin`), Workbench (`--workbench`), and clean window teardown.
- [Presence priority and dual presence](./presence-priority.md) covers `1 App` / `2 Apps` dual presence and custom `provider_priority` via `--presence --pin` and `config.toml`, verified via `--diagnostics`.
