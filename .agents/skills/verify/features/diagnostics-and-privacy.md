# Diagnostics and privacy

Standalone diagnostics prints a local snapshot of Discodex presence settings, privacy switches, detected provider stores, and Discord probe policy without connecting to Discord or leaking full paths or session contents.

## Sub-features

- `diag-isolated` reports isolated `config.toml` state (`Presence enabled: false`, `Discord: Not probed.`) with exit code `0`.
- `diag-privacy-toggle` reflects changes to `show_project_names`, `show_file_names`, and `share_reasoning` in the rendered report.
- `diag-release-console` verifies that the release `windows_subsystem = "windows"` binary attaches to a real parent console and also supports redirected stdout.

## How to get to it (user POV)

- Run `discodex --diagnostics` in a terminal (PowerShell or Command Prompt).
- Right-click the Discodex tray icon and choose `Diagnostics` (writes `%APPDATA%\Discodex\diagnostics.txt` and opens Notepad).

## Driving it with control-discodex.py

Preconditions:

- `launch` completed and `doctor --run-dir $RUN_DIR` returned `"healthy": true`.
- `$RUN_DIR\appdata\Discodex\config.toml` has `enabled = false`, `foreground_detection = false`, `share_reasoning = false`, `show_project_names = true`, `show_file_names = true`.

- **Baseline diagnostics.** Run `python .agents/skills/verify/scripts/control-discodex.py cli --run-dir $RUN_DIR --save diagnostics/baseline.json -- --diagnostics`. Exit code is `0`; stdout starts with `Discodex diagnostics` and contains `Presence enabled: false`, `Discord: Not probed.`, `Reasoning opt-in: false`, `Project names: true`, and `File names: true`.
- **Tighten privacy settings.** Update `$RUN_DIR\appdata\Discodex\config.toml` to set `show_project_names = false` and `show_file_names = false`.
- **Confirm privacy reflection.** Run `python .agents/skills/verify/scripts/control-discodex.py cli --run-dir $RUN_DIR --save diagnostics/privacy-hidden.json -- --diagnostics`. Exit code is `0`; stdout contains `Project names: false` and `File names: false`, and omits raw filesystem paths.
- **Release console probe.** Run `python .agents/skills/verify/scripts/control-discodex.py release-console-check --run-dir $RUN_DIR --save diagnostics/release-console.json`. Exit code is `0`; stdout contains `Release diagnostics are visible in a parent console and redirected stdout.`.
- **Restore baseline config.** Restore `show_project_names = true` and `show_file_names = true` in `$RUN_DIR\appdata\Discodex\config.toml` before running other feature recipes.

## Gotchas

- Running `target\release\discodex.exe` directly from inside `Documents\Discodex\target\release\` can fail with `0xC0000142` (`STATUS_DLL_INIT_FAILED`). Always run through `control-discodex.py`, which stages the binary in `%TEMP%`.
- Standalone `--diagnostics` intentionally never connects to Discord IPC; `Discord: Not probed.` is the expected healthy value, not an error.
- The tray `Diagnostics` menu item requires the single-instance tray daemon (`Local\Discodex.SingleInstance`) and opens Notepad; do not kill the user's running tray to test it.
