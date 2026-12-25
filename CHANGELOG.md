# Changelog

All notable user-facing changes to Discodex are documented here.

## 0.5.0 - 2026-12-26

### Added

- Redesigned main window with five pages: **Live**, **Usage**, **Projects**, **Discord**, and **Settings**.
- **Live** shows each agent as a pet at a desk, with its steps, a half-hour timeline of the last 24 hours, and finished runs.
- **Usage** shows a block chart you can hover, a map of which agents and models worked on which projects, cache savings, budgets, busiest hours, a streak calendar, and records.
- **Projects** shows your biggest projects as a city, with search and per-session details.
- **Discord** previews your profile and shows what each privacy switch lets through.
- **Settings** gathers themes, alerts, the top bar, saved history, prices, and diagnostics. Alerts have separate choices for runs that finish and agents that need you.
- Agent time per day and hour, half-hour activity, cost per model in each session, and a two-day alert history.
- Prices for `claude-opus-5-6`, `claude-sonnet-5-6`, `glm-5.4`, `kimi-k3-1-pro-fast`, and `deepseek-v4-1-flash-1214-fast`, including Claude models served by Databricks as `system.ai.*`.
- Usage from Claude accounts set up in T3 Code, which keep their logs in separate folders.
- `animate_window`, `sound_on_complete`, `alert_on_input`, and `sound_on_input` in `config.toml`.

### Changed

- **Overview**, **Budgets**, and plan comparisons moved into **Usage**. **Sessions** moved into **Projects**, and **Presence** is now **Discord**. The old command-line flags still open the matching page.
- `min_duration_secs` now also applies to the top bar popup for finished runs.
- Costs update right after an app update that changes prices, instead of when an agent next writes to its logs.
- Models without a price now say so next to the total they are missing from.

### Removed

- The `Area`, `Bar`, and `Dots` chart styles with their `c` shortcut, drag-to-compare, and the calls metric.

## 0.4.0 - 2026-12-22

### Added

- Top-edge **Dynamic Island HUD** (`--hud` and tray toggle) with a slim click-through resting bar, VSync-spring expand/collapse, `Needs input` approval-wait indicators, passive waiting state tracking (T3 Code PR watches and Antigravity), auto-peek alerts with optional chime, click-to-focus, and automatic hiding during fullscreen apps and window drags.
- 15 selectable color themes (`T` picker with live hover preview and tray submenu) paired with animated pixel pets in compact and expanded HUD popups, plus independent `Match theme`, per-pet override, and `Off` controls.
- Resizable desktop **Workbench** (`--workbench`), **Live Agents** (`--live`) with step checklists, recent completions, and Windows tray balloon notifications, **Budgets & Plan ROI** (`--budgets`) with daily/weekly/monthly soft caps, 30-day forecasts, and subscription comparisons, and headless JSON CLI output (`--stats`, `--live --json`, `--projects --json`, `--sessions --json`).
- Local SQLite usage index (`%APPDATA%\Discodex\discodex.db`), **Projects** (`--projects`) with worktree rollup, **Sessions** (`--sessions`) with expandable telemetry drawers, and manual `Save` / `Purge` archive snapshots that survive harness log rotation.
- Dual Discord Rich Presence (`1 App` / `2 Apps`) and visual **Presence Priority** controls (`--presence`) across all 32 providers.
- Rich session tracking and usage support for **T3 Code**, **ZCode**, and expanded **DeepSeek Harness v4** (bringing coverage to 43 provider targets across 32 providers and 17 usage harnesses).
- Official Standard API base-rate pricing entries for `gpt-6.3-astra`, `gpt-6.2-sol`, `gpt-5.5`, `gemini-helium`, DeepSeek v4, and GLM models.

### Changed

- Overhauled GPUI charts with a monochrome Zinc palette, `Area`/`Bar`/`Dots` modes, drag-to-compare range inspection, rolling `Last 24h` window, and preserved known spend (`*` partial indicator) on mixed priced/unpriced buckets.
- Reduced idle CPU and disk I/O by caching HUD file reads by stamp, slowing resting ticks, pruning discovery walks, short-circuiting unchanged cache writes, gating SQLite polling, and scanning newest usage sources first with large streaming JSONL support.
- Refreshed the app icon and Beacon brand assets and launched the interactive Discodex console website.
- Consolidated provider metadata, source adapters, usage aggregation, worker orchestration, and HUD modules across the codebase.

### Fixed

- Recovered the tray and HUD automatically after Windows sleep/wake, guarded GPUI resize extents, and debounced resting suppression.
- Suppressed subagent notifications and duplicate T3 Code, DeepSeek, and Codex presence updates, prevented intermediate completion alerts during queued T3 Code PR watches, and added `SlotThrottle` for Discord presence updates.
- Preserved Codex forked subagent session identity, tracked Claude Desktop plans and cleared released sessions, validated full 128-bit source fingerprints before reusing CLI cache, and fixed Watching header formatting on Discord.

## 0.3.0 - 2026-11-22

### Added

- Native Windows GPUI Usage Dashboard cockpit (`Compact` tray popup and `Wide` two-column analytics cockpit, toggleable via `w` or `discodex --usage --wide`) tracking local token usage, cache hit rates, cache savings, task time, and API cost estimates across 16 harnesses (`codex`, `claude-code`, `antigravity`, `deepseek-harness`, `gemini-cli`, `qwen-code`, `opencode`, `kilo-code`, `factory-droid`, `copilot-cli`, `junie`, `cline`, `roo-code`, `zed`, `crush`, `aider`).
- Interactive usage charts with `Tokens`/`Cost`/`Calls` metrics, `Bar`/`Area` styles (`c`), `Mix`/`Providers` stacked breakdowns, 24-hour local timeline on `Today`, and hover crosshairs with exact readouts.
- `12-Week` streak calendar and `7×24` `Peak Hours` activity heatmaps, `Token Mix` 5-way composition bar, proportional provider share filter chips, and sortable model rows with click-to-expand breakdown drawers.
- Background tray preloader and metadata-only local cache (`%APPDATA%\Discodex\usage-cache.json`) across all four periods (`Today`, `7d`, `30d`, `All`) for instant popup opens and period switching.
- Bundled official Standard API base-rate pricing catalog (checked `2026-11-19`) with effort-suffixed model lookup and custom `%APPDATA%\Discodex\usage-rates.toml` overrides.
- Local diagnostics (`discodex --diagnostics` and tray action) reporting detected providers, store access, watcher state, and Discord IPC health without exposing paths or session contents.
- Opt-in privacy controls for reasoning headings and visible project/file names.
- Automatic tray icon recovery when Windows Explorer restarts, plus tray lifecycle controls and a console-free launcher.

### Changed

- Updated the Google Antigravity adapter for v2 workspace paths and preserved model variants.
- Updated the Discodex Rich Presence badge and refreshed the website with an interactive Compact/Wide Usage Cockpit preview.

### Fixed

- Attached release diagnostic CLI output to the parent Windows console so `--diagnostics` prints cleanly from release builds.
- Reconciled copied Claude responses to their original session and day before period filtering to prevent double-counting.
- Resolved effort-suffixed model IDs to bundled base rates without overriding exact model entries.
- Deferred Wide/Compact window resize off the click handler stack and clamped popup placement to the active monitor work area.

## 0.2.0 - 2026-10-23

### Fixed

- Discodex starts even when Windows denies access to the optional launch-at-login registry setting. Starting with that option disabled no longer requests registry write access when there is no entry to remove.
- Startup errors identify the failing step, and startup-setting failures are recorded in the local diagnostic log.

### Added

- Rich session tracking and Discord artwork for DeepSeek Harness, including model, reasoning effort, project, file, tool activity, phase, and elapsed time from v4 JSONL/Zstandard logs.
- Rich session tracking for Gemini CLI, Qwen Code, GitHub Copilot CLI, Factory Droid, Kiro, Cursor, Windsurf/Cascade, Junie, Aider, Cline, Roo Code, Continue, Block Goose, Charm Crush, OpenCode, Zed, and Kilo Code.
- Session adapters for harnesses that keep their activity in a rewritten document or in a database, with a polling path for the database-backed providers.
- A live test that checks the adapters against the session files that are installed on the machine (`cargo test -- --ignored live_`).
- One normalised 512px mark per harness in `assets/logos/`, rebuilt by `tools/logos/build.py` from pinned sources with a recorded digest.

### Changed

- Session-backed providers use log activity alone; window focus no longer affects their selection. Focused-app detection is reserved for providers without session tracking.
- Providers that gained a session adapter but keep a useful focused fallback now report the session while it runs and fall back to the focused window otherwise.
- Provider artwork is served from this repository instead of hotlinked vendor sites and third-party icon packages, so a mark cannot disappear or silently change upstream. Every mark now shares one plate geometry, corner radius and optical size.

## 0.1.1 - 2026-09-12

### Fixed

- Restore the Codex Rich Presence artwork so Discord no longer shows a missing-image placeholder.

## 0.1.0 - 2026-09-12

### Added

- Native Windows tray application for Discord Rich Presence.
- Rich local session tracking for OpenAI Codex.
- Rich local session tracking for Claude Code.
- Focused-app detection for popular AI apps, browsers, editors, and IDE extensions.
- Provider-aware Discord presence labels.
- Automatic Discord IPC reconnection and presence health checks.
- Per-user **Start with Windows** support.
- Runtime TOML configuration with live reload.
- Tray controls for presence, focused-app detection, test activity, configuration, and exit.
- Privacy filtering that excludes prompts, responses, full paths, raw commands, tool arguments, tool output, and window titles from Discord.
