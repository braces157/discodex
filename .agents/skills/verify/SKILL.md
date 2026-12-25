---
name: verify
description: "Drive and verify Discodex (Windows native Rust tray app, headless CLI, and GPUI Usage Dashboard / Workbench / Dynamic Island HUD) in an isolated temp environment without disturbing the user's running tray instance or %APPDATA%\\Discodex. Use whenever proving a feature, bug fix, CLI output, privacy boundary, or GPUI window change in Discodex."
---

# Verify Discodex

Discodex is a single-binary Windows application (`discodex.exe`) with three user-facing surfaces:

1. **Headless CLI** (`--diagnostics`, `--stats`, `--live`, `--projects`, `--sessions`, `--period 24h|7d|30d|all`, `--json`) — primary scriptable verification surface; acquires no single-instance mutex and runs fully isolated under a disposable `APPDATA`.
2. **Native GPUI windows** (`--usage`, `--usage --wide`, `--presence`, `--projects`, `--sessions`, `--live`, `--budgets`, `--workbench`, `--hud --peek`) — acquires per-surface Win32 mutexes (`Local\Discodex.Usage.Popup`, `Local\Discodex.Workbench`, `Local\Discodex.Hud`).
3. **System tray & Discord Rich Presence daemon** (default launch, `--quit`, `--restart`) — acquires `Local\Discodex.SingleInstance` per Windows session. **Cannot run side by side** with an already-running tray instance.

All verification commands run through the bundled helper script:

```powershell
python .agents/skills/verify/scripts/control-discodex.py <subcommand> ...
```

## Isolation rules

- **Never touch the user's `%APPDATA%\Discodex` or running tray instance.** The helper sets `APPDATA` to a disposable `<run-dir>\appdata` and overrides `CODEX_HOME`, `CLAUDE_CONFIG_DIR`, and `DSH_HOME` to `<run-dir>\fixtures\*`.
- **Stage the release binary to `%TEMP%`.** Running `target\release\discodex.exe` directly from inside `Documents\Discodex\target\release\` can fail on Windows with `0xC0000142` (`STATUS_DLL_INIT_FAILED`). `control-discodex.py launch` copies the built binary into `<run-dir>\bin\discodex.exe` automatically.
- **Refuse to double-drive occupied mutexes.** If `doctor` reports `Local\Discodex.Usage.Popup`, `Local\Discodex.Workbench`, or `Local\Discodex.Hud` is already held by the user, do not force-close it; report the occupied mutex and skip only that window entry point.
- **Provider root caveat:** `dirs::home_dir()` on Windows reads `FOLDERID_Profile` rather than `USERPROFILE`. Setting `CODEX_HOME`, `CLAUDE_CONFIG_DIR`, and `DSH_HOME` isolates those three adapters, while other adapters still see real local roots on disk if present. Seeded assertions should target isolated `APPDATA` state (`config.toml`, `live-agents.json`) or the seeded `codex` fixture project (`discodex-verify-fixture`).

## Launch

Build the release binary once (if not already fresh), stage it into a disposable run directory, and seed isolated config and fixtures:

```powershell
$RUN_ID = "verify-" + (Get-Date -Format "yyyyMMdd-HHmmss")
$RUN_DIR = Join-Path $env:TEMP "discodex-run-$RUN_ID"
$EVIDENCE_DIR = Join-Path $env:TEMP "discodex-evidence-$RUN_ID"

python .agents/skills/verify/scripts/control-discodex.py launch `
  --run-dir $RUN_DIR `
  --evidence-dir $EVIDENCE_DIR `
  --build
```

Omit `--build` if `target\release\discodex.exe` was just built in this session.

**Ready condition:** `launch` exits `0`, prints JSON with `"ready": true`, stages `<run-dir>\bin\discodex.exe`, creates `<run-dir>\appdata\Discodex\config.toml` (with `enabled = false`, `foreground_detection = false`, `start_with_windows = false`), seeds `<run-dir>\appdata\Discodex\live-agents.json` and `<run-dir>\fixtures\codex\sessions\rollout-verify.jsonl`, and creates `<evidence-dir>` **outside** `<run-dir>`.

## Doctor

Run this read-only check before driving any feature, or whenever anything looks off:

```powershell
python .agents/skills/verify/scripts/control-discodex.py doctor --run-dir $RUN_DIR
```

`doctor` verifies:

- The staged binary exists and matches `target\release\discodex.exe` (size and mtime).
- `APPDATA` is isolated inside `<run-dir>` and is not the live user `%APPDATA%`.
- `<evidence-dir>` exists and is outside `<run-dir>` so cleanup cannot delete proof.
- Single-instance mutex status for `Local\Discodex.SingleInstance` (tray), `Local\Discodex.Usage.Popup`, `Local\Discodex.Workbench`, and `Local\Discodex.Hud`.
- Standalone `--diagnostics` exits `0` against the isolated `APPDATA` and reports `Presence enabled: false`.

Exit code `0` means the instance is healthy to drive.

## Drive

Read the feature index at [features/README.md](features/README.md) first, then follow the matching feature file.

Common harness commands:

```powershell
# Run any headless CLI command with isolated APPDATA and fixtures, saving proof
python .agents/skills/verify/scripts/control-discodex.py cli `
  --run-dir $RUN_DIR `
  --save diagnostics/isolated.json `
  -- --diagnostics

# Verify release console attachment + redirected stdout (tools/verify_release_diagnostics.py)
python .agents/skills/verify/scripts/control-discodex.py release-console-check `
  --run-dir $RUN_DIR `
  --save diagnostics/release-console.json

# Open a native GPUI window (use --pin for popups so focus loss does not auto-close them)
python .agents/skills/verify/scripts/control-discodex.py open-window `
  --run-dir $RUN_DIR `
  --title "Discodex Usage" `
  -- --usage --wide --pin

# Capture a PNG screenshot of the open GPUI window into <evidence-dir>
python .agents/skills/verify/scripts/control-discodex.py screenshot `
  --run-dir $RUN_DIR `
  --title "Discodex Usage" `
  --save dashboard/usage-wide.png

# Close only the GPUI window(s) started by this run
python .agents/skills/verify/scripts/control-discodex.py close-window --run-dir $RUN_DIR
```

## Evidence

Store all proof artifacts under `$EVIDENCE_DIR` (created outside `$RUN_DIR` by `launch`).

Proof standards:

- **Exercise the real user path:** run the real staged `discodex.exe` with CLI flags or real GPUI windows, never internal unit-test helpers as a substitute for end-to-end verification.
- **Capture action and resulting state:** CLI proof JSON files saved by `cli --save` record the exact command, exit code, stdout, stderr, and isolated env overrides.
- **Verify side effects independently:** after mutating `config.toml` or fixtures, prove the change through a second read-only command (for example, `--diagnostics` or `--stats --json`), not just by reading the file back.
- **UI proof:** capture a PNG screenshot via `screenshot --save` and verify non-zero dimensions and visible Discodex UI content.
- **Safe mode check:** isolated runs set `enabled = false` and `foreground_detection = false` so Discord IPC is never probed; confirm `"Discord: Not probed."` in `--diagnostics` output rather than assuming it.

## Cleanup

Always run cleanup at the end of a run — **and after every failed iteration** — so no GPUI windows or temp directories are stranded:

```powershell
python .agents/skills/verify/scripts/control-discodex.py cleanup --run-dir $RUN_DIR
```

`cleanup`:

- Sends `WM_CLOSE` (then terminates only if needed) strictly to the exact PIDs recorded in `<run-dir>\state.json`. It **never** kills by process name and **never** touches the user's running tray process.
- Deletes `<run-dir>` (staged binary, disposable `APPDATA`, fixtures, `state.json`).
- **Preserves `$EVIDENCE_DIR`** and prints the list of surviving proof files. Confirm the expected artifacts exist in `$EVIDENCE_DIR` after cleanup finishes.

## Helpers

- [scripts/control-discodex.py](scripts/control-discodex.py) — Python 3 stdlib-only harness implementing `launch`, `doctor`, `cli`, `release-console-check`, `open-window`, `screenshot`, `close-window`, and `cleanup`. Run `python .agents/skills/verify/scripts/control-discodex.py --help` for full flags.
- [features/README.md](features/README.md) — maintained user-facing feature map and verification contract.
