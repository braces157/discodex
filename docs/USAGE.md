# Track model usage

Click the Discodex tray icon to open the GPUI usage cockpit in Compact or Wide view. Right-click still opens the tray menu. You can also run the cockpit independently:

```powershell
cargo run --release -- --usage
cargo run --release -- --usage --wide
cargo run --release -- --workbench
cargo run --release -- --hud
```

The popup closes with Escape, its close button, or a click outside it. Pin (`p`) keeps it open while you use other windows, `w` toggles Compact and Wide layout, `c` switches between Stacked Bar and Area charts, `1`–`4` switch periods, and `r` refreshes. Use the top navigation bar (or `--live` / `--projects` / `--sessions` / `--budgets` / `--presence`) to switch between **Live**, **Overview**, **Projects**, **Sessions**, **Budgets**, and **Presence**. Click the Workbench icon in the header (or run `--workbench` / tray **Open Workbench**) to open a movable, resizable, minimizable desktop window that stays open alongside your editor. Closing either window leaves Discord presence running.

## Live Agents, Budgets &amp; Headless CLI

- **Top-Edge Dynamic Island HUD (`--hud` / `--hud --peek`):** When enabled (`hud.enabled = true`, toggleable from the tray menu **Top-Edge HUD**), dwelling on the top-center monitor bezel (`hud.hover_delay_ms`, default `240ms`) glides down a non-activating pure-black island showing active agents (`Needs input`, `Running`, `Planning`, `Done`) and collapsible step checklists when reported by the harness. Automatically suppressed during fullscreen apps and mouse drags, with optional `auto_peek` on completion or approval waits.
- **Live Agents (`--live`):** Shows active rich-session agents observed by the running tray worker (`%APPDATA%\Discodex\live-agents.json`, metadata-only with opaque IDs) alongside step progress and a ring buffer of recently completed runs. When `notifications.notify_on_complete = true` in `config.toml`, Discodex posts a native Windows tray balloon notification whenever a run lasting at least `notifications.min_duration_secs` finishes.
- **Budgets &amp; Plan ROI (`--budgets`):** Set local Daily, Weekly, and Monthly soft spend caps, view a 30-day burn-rate projection based on recent 7-day spend, and add flat-rate subscriptions (`[[subscriptions]]` in `config.toml`) to compare monthly plan cost against 30-day Standard API base-rate value.
- **Headless CLI (`--stats`, `--json`):** Query local cached or scanned usage and live agents directly from PowerShell or scripts without launching the GUI:

```powershell
discodex --stats --period 7d
discodex --stats --period 30d --json
discodex --live --json
discodex --projects --period 7d --json
discodex --sessions --period 24h --json
```

## Read usage for a period

Select Last 24h, 7 days, 30 days, or All. Last 24h spans the rolling last 24 local clock hours ending in the current hour, while 7 days and 30 days start at local midnight. The scanner reconciles cumulative counters before selecting timestamped usage, so a recent model does not bring its older token totals into the selected period.

Hero cards show recorded tokens and base-rate API cost estimates with period delta badges and sparklines, followed by a telemetry strip for logged calls, cache hit rate, cache savings, and task time. The interactive chart switches between tokens, cost, and calls, stacked bars or area curves, token mix or provider stacks, and a rolling 24-hour local timeline on Last 24h. Below it sit a 12-Week streak calendar and 7×24 Peak Hours activity heatmap, a Token Mix composition bar, provider filter chips, and sortable model rows with expandable detail drawers.

Calls count distinct logged usage observations. They are not unique sessions, network requests, or failed attempts that left no usage record. Missing fields stay unknown. Charts use the dated records available locally.

Cached input is already part of input tokens. Reasoning output is already part of output tokens. Providers that store uncached input or non-reasoning output separately (such as Claude Code, Antigravity, DeepSeek Harness, Factory Droid, Cline, Roo Code, Zed, OpenCode, and Kilo Code) are normalized to inclusive totals once so categories are never double-counted.

Task wall time uses matched task start and completion timestamps (for example in Codex, DeepSeek Harness, and GitHub Copilot CLI) and includes tools and waits. Concurrent task durations can overlap. Message-only stores do not establish complete task intervals, so their task time remains unknown.

## Automatic prices

Discodex bundles an official rate catalog checked on November 19, 2026. Known exact OpenAI, Claude, Google Gemini, DeepSeek, and Qwen model identifiers receive estimates automatically across harnesses when the required token categories (input, cached input, and output) are recorded. Unknown identifiers or records missing required token categories remain unpriced.

Sources are [OpenAI API pricing](https://developers.openai.com/api/docs/pricing), [Claude API pricing](https://platform.claude.com/docs/en/about-claude/pricing), [Gemini Developer API pricing](https://ai.google.dev/gemini-api/docs/pricing), and [DeepSeek API pricing](https://api-docs.deepseek.com/quick_start/pricing). The catalog retains its source URLs and verification date. It is a bundled snapshot, not a live network request on every refresh.

Displayed costs are approximate Standard API base-rate equivalents. They do not represent subscription charges, Codex credit billing, historical invoices, or taxes. Current catalog rates apply to selected historical usage.

Newer API models can charge separate cache-write premiums, and some providers vary rates by time of day. Available write counts use the catalog's default write price. Missing write counts, longer write lifetimes, long-context, speed-tier, time-of-day, regional, and tool charges can make the estimate incomplete. The popup marks estimates as approximate and reports these assumptions. Reasoning tokens do not incur a second output charge.

## Override rates

The pricing action opens `%APPDATA%\Discodex\usage-rates.toml`. Save custom rates and refresh the popup to override the bundled catalog for that exact provider and model.

Each `[[rates]]` entry uses `provider`, `model`, `input_per_million`, `cached_input_per_million`, `output_per_million`, and optional `cache_write_per_million`. Prices are USD per million tokens and must be finite and nonnegative. Supported `provider` values are `codex`, `claude-code`, `antigravity`, `deepseek-harness`, `gemini-cli`, `qwen-code`, `opencode`, `kilo-code`, `factory-droid`, `copilot-cli`, `junie`, `cline`, `roo-code`, `zed`, `crush`, and `aider`.

A configured cache-write rate is an effective price. Choose a value appropriate to your agreement and cache lifetime. Malformed or duplicate overrides produce a visible warning.

## Coverage and privacy

Supported local stores include:

- **OpenAI Codex** (`codex`) — plain `.jsonl` and compressed `.jsonl.zst` / `.jsonl.zstd` sessions and archives (`CODEX_HOME` supported)
- **Claude Code** (`claude-code`) — project `.jsonl` logs (`CLAUDE_CONFIG_DIR` supported)
- **Google Antigravity** (`antigravity`) — `transcript.jsonl` conversation logs under `~\.gemini\antigravity\brain`
- **T3 Code** (`t3-code`) — ACP provider `transcript.jsonl` conversation logs under `~\.t3\userdata\providers\antigravity` (each thread tracked as its own session)
- **DeepSeek Harness** (`deepseek-harness`) — `session.v4.jsonl` and compressed `session.v4.jsonl.zstd` logs (`DSH_HOME` / `DEEPSEEK_HARNESS_HOME` supported)
- **Gemini CLI** (`gemini-cli`) — `chats/*.json` and `chats/*.jsonl` transcripts
- **Qwen Code** (`qwen-code`) — `chats/*.jsonl` telemetry and assistant logs
- **OpenCode** (`opencode`) — SQLite `opencode*.db` message tables (deduplicated across v1/v2 tables)
- **Kilo Code** (`kilo-code`) — SQLite `kilo*.db` message tables
- **Factory Droid** (`factory-droid`) — session-level `*.settings.json` totals
- **GitHub Copilot CLI** (`copilot-cli`) — `events.jsonl` / session `.jsonl` usage events
- **Junie** (`junie`) — `events.jsonl` LLM response metadata
- **Cline** (`cline`) and **Roo Code** (`roo-code`) — task `ui_messages.json` API request entries
- **Zed** (`zed`) — SQLite `threads.db` thread token usage
- **Crush** (`crush`) — SQLite `crush.db` session token columns when present
- **Aider** (`aider`) — `.aider.chat.history.md` token reports (bounded shallow scan)

Missing local directories for harnesses you have not installed are skipped silently. Focused-window-only apps (such as web ChatGPT, Claude web, Gemini web, Perplexity, or Poe) and harnesses that do not record local token counts cannot supply token usage.

The scanner caches parsed source files and materialized session summaries locally in `%APPDATA%\Discodex\discodex.db` (SQLite WAL, keyed by opaque source digests and file/WAL fingerprints) and persists the aggregated snapshot to `%APPDATA%\Discodex\usage-cache.json` so cold restarts hydrate without reparsing unchanged logs and the popup opens instantly. By default `discodex.db` mirrors live source logs—deleting a source log removes its live contribution on the next scan. Use the footer **Save** button to snapshot reconciled sessions into the local archive so history survives future harness log deletion (without double-counting active sessions in place), and **Purge** (two-step confirmation) to erase saved snapshots at any time. Two edge-case limitations apply to saved archives: moving an Aider `.aider.chat.history.md` file to a different scanned path changes its path-derived session handle and may count it again, and if a multi-file session is partially deleted on disk before clicking **Save** again, the newer live snapshot replaces the earlier archive for that session handle. Limits on scanned files, bytes, lines, and metadata records produce coverage warnings.

Snapshots, `usage-cache.json`, and `discodex.db` contain model identifiers, effort, opaque session handles, local-only repo/folder basenames (rolling up git worktrees to their parent repo name), numeric usage, timestamps, and pricing metadata. They exclude prompts, responses, reasoning prose, tool arguments, raw conversation IDs, and raw absolute paths. The popup opens no network listener and adds no usage totals to Discord.

## Build the GPUI window

Windows release builds require the Windows SDK shader compiler `fxc.exe`. Make it available on PATH or set `GPUI_FXC_PATH` to its full path before building. GPUI uses Direct3D for the native popup.

If `where.exe fxc.exe` returns more than one path, set `GPUI_FXC_PATH` to one full executable path. GPUI 0.2.2 does not choose a single compiler from multiple PATH matches.
