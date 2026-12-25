# Presence priority and dual presence

Presence settings let a user choose between 1-app and 2-app simultaneous Discord Rich Presence and pin a custom provider display priority order without hand-editing TOML.

## Sub-features

- `presence-window` opens the GPUI popup directly on the `Presence` tab (`--presence --pin`).
- `presence-dual-mode` reflects `dual_presence = true` (`2 Discord slots`) vs `dual_presence = false` (`1 Discord slot`) in `--diagnostics`.
- `presence-priority-order` reflects custom `provider_priority` ordering in `--diagnostics`.

## How to get to it (user POV)

- Right-click the Discodex tray icon and choose `Presence Priority...` or toggle `Show 2 Presences`.
- Run `discodex --presence` in a terminal, or click the `Presence` tab in the Usage Dashboard / Workbench.
- Edit `dual_presence` and `provider_priority` in `%APPDATA%\Discodex\config.toml`.

## Driving it with control-discodex.py

Preconditions:

- `launch` completed and `doctor --run-dir $RUN_DIR` returned `"healthy": true`.
- `doctor` reports `mutexes_held.usage_popup` is `false`.

- **Open Presence tab.** Run `python .agents/skills/verify/scripts/control-discodex.py open-window --run-dir $RUN_DIR --title "Discodex Usage" -- --presence --pin`. Exit code is `0`; window `Discodex Usage` opens on the Presence tab.
- **Capture Presence screenshot.** Run `python .agents/skills/verify/scripts/control-discodex.py screenshot --run-dir $RUN_DIR --title "Discodex Usage" --save presence/presence-tab.png`. Exit code is `0`; PNG shows the Presence settings view.
- **Close Presence popup.** Run `python .agents/skills/verify/scripts/control-discodex.py close-window --run-dir $RUN_DIR`. Exit code is `0`; popup closes cleanly.
- **Configure single presence + custom priority.** Set `dual_presence = false` and `provider_priority = ["claude-code", "codex"]` in `$RUN_DIR\appdata\Discodex\config.toml`.
- **Confirm via diagnostics.** Run `python .agents/skills/verify/scripts/control-discodex.py cli --run-dir $RUN_DIR --save presence/diagnostics-priority.json -- --diagnostics`. Exit code is `0`; stdout reflects single-presence mode (`Dual presence enabled: false`) and the configured provider priority order (`Claude Code`, `Codex`).
- **Restore baseline config.** Restore `dual_presence = true` and `provider_priority = []` in `$RUN_DIR\appdata\Discodex\config.toml`.

## Gotchas

- `--presence` shares the `Local\Discodex.Usage.Popup` mutex and window title `Discodex Usage` with `--usage`; close any existing `Discodex Usage` window from this run before opening `--presence`.
- Dual presence falls back to 1 slot if secondary Discord application ID is missing or identical to the primary ID; default builds embed two distinct IDs.
- Always pass `--pin` with `--presence` so focus changes during screenshot capture do not auto-dismiss the popup.
