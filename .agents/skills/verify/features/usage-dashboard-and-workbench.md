# Usage dashboard and workbench

Discodex renders a native GPUI Usage popup (`Discodex Usage`) in Compact or Wide layout and a resizable desktop Workbench (`Discodex Workbench`) showing Live Agents, Overview, Projects, Sessions, Budgets, and Presence.

## Sub-features

- `ui-usage-wide` opens the Wide GPUI cockpit (`--usage --wide --pin`) without stealing or corrupting user state.
- `ui-workbench` opens the resizable desktop Workbench (`--workbench`).
- `ui-tab-launch` opens directly onto `--projects`, `--sessions`, `--live`, or `--budgets`.
- `ui-clean-close` exits cleanly on `WM_CLOSE` via `close-window`.

## How to get to it (user POV)

- Left-click the Discodex tray icon to open the Usage popup, or right-click and choose `Usage Dashboard` / `Open Workbench`.
- Run `discodex --usage`, `discodex --usage --wide`, `discodex --workbench`, or tab flags (`--live`, `--projects`, `--sessions`, `--budgets`) from a terminal.
- Inside the window, press `1`-`4` for period (`24h`, `7d`, `30d`, `All`), `w` to toggle Compact/Wide, `c` to cycle chart style, `r` to refresh, `p` to pin, and `Esc` to step back or close.

## Driving it with control-discodex.py

Preconditions:

- `launch` completed and `doctor --run-dir $RUN_DIR` returned `"healthy": true`.
- `doctor` reports `mutexes_held.usage_popup` is `false` (for Usage popup) and `mutexes_held.workbench` is `false` (for Workbench).

- **Open Wide Usage popup.** Run `python .agents/skills/verify/scripts/control-discodex.py open-window --run-dir $RUN_DIR --title "Discodex Usage" -- --usage --wide --pin`. Exit code is `0`; JSON reports `"opened": true`, non-zero `hwnd`, and tracked `pid`.
- **Capture Usage screenshot.** Run `python .agents/skills/verify/scripts/control-discodex.py screenshot --run-dir $RUN_DIR --title "Discodex Usage" --save dashboard/usage-wide.png`. Exit code is `0`; JSON reports non-zero `bytes` and `dimensions`, and the PNG shows the GPUI Usage Dashboard.
- **Close Usage popup.** Run `python .agents/skills/verify/scripts/control-discodex.py close-window --run-dir $RUN_DIR`. Exit code is `0`; JSON reports `"closed": true` for the tracked PID.
- **Open Workbench.** Run `python .agents/skills/verify/scripts/control-discodex.py open-window --run-dir $RUN_DIR --title "Discodex Workbench" -- --workbench`. Exit code is `0`; JSON reports `"opened": true` and `title: "Discodex Workbench"`.
- **Capture Workbench screenshot.** Run `python .agents/skills/verify/scripts/control-discodex.py screenshot --run-dir $RUN_DIR --title "Discodex Workbench" --save dashboard/workbench.png`. Exit code is `0`; PNG is saved to `$EVIDENCE_DIR\dashboard\workbench.png`.
- **Close Workbench.** Run `python .agents/skills/verify/scripts/control-discodex.py close-window --run-dir $RUN_DIR`. Exit code is `0`; Workbench exits cleanly.

## Gotchas

- Always pass `--pin` when opening popup modes (`--usage`, `--usage --wide`, `--presence`). Unpinned popups automatically quit as soon as another window takes focus.
- `open-window` refuses to launch if `Local\Discodex.Usage.Popup` or `Local\Discodex.Workbench` is already held by a user window. Report that mutex as occupied rather than killing the user's window.
- GPUI renders on the desktop session; screenshots require an active interactive Windows desktop (not a locked or headless session 0 runner).
