# Track model usage

Click the Discodex tray icon to open Discodex as a popup. Right-click opens the tray menu. You can also open it directly:

```powershell
cargo run --release -- --usage
cargo run --release -- --usage --wide
cargo run --release -- --workbench
cargo run --release -- --hud
```

The popup closes with Escape, its close button, or a click outside it. The pin keeps it open while you use other windows, and the button beside it opens the full window, which you can move and resize. Closing either one leaves Discord presence running.

| Page | What it shows | Flag |
| --- | --- | --- |
| **Live** | Agents that are running, waiting, or need you, the last 24 hours in half-hour blocks, and finished runs | `--live` |
| **Usage** | Cost or tokens per agent, where the work went, cache savings, budgets, busiest hours, streaks, and models | `--usage`, `--budgets` |
| **Projects** | Your biggest projects as a city, then every project and its sessions | `--projects`, `--sessions` |
| **Discord** | What your profile shows and which agent goes first | `--presence` |
| **Settings** | Themes, alerts, the top bar, saved history, prices, and diagnostics | |

| Key | Action |
| --- | --- |
| `Ctrl` + `1`–`5` | Go to a page |
| `Ctrl` + `Tab` | Go to the next page |
| `1`–`4` | Last 24h, 7 days, 30 days, or All |
| `R` | Read usage again |
| `W` | Make the popup wider or narrower |
| `P` | Pin the popup |
| `T` | Open **Settings** to choose a theme |
| `Tab`, then `Enter` | Use any control without a mouse |

## Live Agents, Budgets &amp; Headless CLI

- **Top-Edge Dynamic Island HUD (`--hud` / `--hud --peek`):** When enabled (`hud.enabled = true`, toggleable from the tray menu **Top-Edge HUD**), dwelling on the top-center monitor bezel (`hud.hover_delay_ms`, default `240ms`) glides down a non-activating pure-black island showing active agents (`Needs input`, `Running`, `Planning`, `Done`) and collapsible step checklists when reported by the harness. Automatically suppressed during fullscreen apps and mouse drags, with optional `auto_peek` on completion or approval waits.
- **Live Agents (`--live`):** Shows active rich-session agents observed by the running tray worker (`%APPDATA%\Discodex\live-agents.json`, metadata-only with opaque IDs) alongside step progress and a ring buffer of recently completed runs. When `notifications.notify_on_complete = true` in `config.toml`, Discodex posts a native Windows tray balloon notification whenever a run lasting at least `notifications.min_duration_secs` finishes.
- **Budgets and plans (`--budgets`):** On the **Usage** page, set a daily, weekly, or monthly budget for the matching period. Open **Models and plans** to add subscriptions (`[[subscriptions]]` in `config.toml`) and compare each monthly price with 30 days of API-priced use.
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

The chart stacks one block per fixed amount, colored by agent. Point at a column to see its exact numbers, or click an agent in the list to see it alone. Switch between **Cost** and **Tokens** at the top right. When a model has no price, the page names it next to the total, because that total is then too low.

Requests count distinct logged usage observations. They are not unique sessions, network requests, or failed attempts that left no usage record. Missing fields stay unknown. Charts use the dated records available locally.

Cached input is already part of input tokens. Reasoning output is already part of output tokens. Providers that store uncached input or non-reasoning output separately (such as Claude Code, Antigravity, DeepSeek Harness, Factory Droid, Cline, Roo Code, Zed, OpenCode, and Kilo Code) are normalized to inclusive totals once so categories are never double-counted.

Agent time uses matched task start and completion timestamps (for example in Codex, DeepSeek Harness, and GitHub Copilot CLI) and includes tools and waits. Concurrent task durations can overlap. Message-only stores do not establish complete task intervals, so their task time remains unknown.

## Automatic prices

Discodex bundles an official rate catalog checked on November 19, 2026. Prices for Claude 5.6, GLM-5.4, and the Databricks `-fast` models were added on December 25, 2026. Known exact OpenAI, Claude, Google Gemini, DeepSeek, and Qwen model identifiers receive estimates automatically across harnesses when the required token categories (input, cached input, and output) are recorded. Unknown identifiers or records missing required token categories remain unpriced.

Sources are [OpenAI API pricing](https://developers.openai.com/api/docs/pricing), [Claude API pricing](https://platform.claude.com/docs/en/about-claude/pricing), [Gemini Developer API pricing](https://ai.google.dev/gemini-api/docs/pricing), [DeepSeek API pricing](https://api-docs.deepseek.com/quick_start/pricing), [Z.ai pricing](https://docs.z.ai/guides/overview/pricing), and [Databricks model serving](https://www.databricks.com/product/pricing/foundation-model-serving). The catalog retains its source URLs and verification date. It is a bundled snapshot, not a live network request on every refresh.

Displayed costs are approximate Standard API base-rate equivalents. They do not represent subscription charges, Codex credit billing, historical invoices, or taxes. Current catalog rates apply to selected historical usage.

Newer API models can charge separate cache-write premiums, and some providers vary rates by time of day. Available write counts use the catalog's default write price. Missing write counts, longer write lifetimes, long-context, speed-tier, time-of-day, regional, and tool charges can make the estimate incomplete. **About these numbers** on the **Usage** page explains this. Reasoning tokens do not incur a second output charge.

## Override rates

**Add prices** on the **Usage** page and **Edit** next to **Model prices** in **Settings** open `%APPDATA%\Discodex\usage-rates.toml`. Save the file to override the bundled catalog for that exact provider and model.

Each `[[rates]]` entry uses `provider`, `model`, `input_per_million`, `cached_input_per_million`, `output_per_million`, and optional `cache_write_per_million`. Prices are USD per million tokens and must be finite and nonnegative. Supported `provider` values are `codex`, `claude-code`, `antigravity`, `deepseek-harness`, `gemini-cli`, `qwen-code`, `opencode`, `kilo-code`, `factory-droid`, `copilot-cli`, `junie`, `cline`, `roo-code`, `zed`, `crush`, and `aider`.

A configured cache-write rate is an effective price. Choose a value appropriate to your agreement and cache lifetime. Malformed or duplicate overrides produce a visible warning.

## Coverage and privacy

Supported local stores include:

- **OpenAI Codex** (`codex`) — plain `.jsonl` and compressed `.jsonl.zst` / `.jsonl.zstd` sessions and archives (`CODEX_HOME` supported)
- **Claude Code** (`claude-code`) — project `.jsonl` logs (`CLAUDE_CONFIG_DIR` supported), plus the folders of Claude accounts set up in T3 Code, read from `~\.t3\userdata\settings.json`. Restart Discodex after adding an account there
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

The scanner caches parsed source files and materialized session summaries locally in `%APPDATA%\Discodex\discodex.db` (SQLite WAL, keyed by opaque source digests and file/WAL fingerprints) and persists the aggregated snapshot to `%APPDATA%\Discodex\usage-cache.json` so cold restarts hydrate without reparsing unchanged logs and the popup opens instantly. By default `discodex.db` mirrors live source logs—deleting a source log removes its live contribution on the next scan. Use **Save now** next to **Saved history** in **Settings** to snapshot reconciled sessions into the local archive so history survives future harness log deletion (without double-counting active sessions in place), and **Clear** (asks first) to erase saved snapshots at any time. Two edge-case limitations apply to saved archives: moving an Aider `.aider.chat.history.md` file to a different scanned path changes its path-derived session handle and may count it again, and if a multi-file session is partially deleted on disk before clicking **Save now** again, the newer live snapshot replaces the earlier archive for that session handle. Limits on scanned files, bytes, lines, and metadata records produce coverage warnings.

Snapshots, `usage-cache.json`, and `discodex.db` contain model identifiers, effort, opaque session handles, local-only repo/folder basenames (rolling up git worktrees to their parent repo name), numeric usage, timestamps, and pricing metadata. They exclude prompts, responses, reasoning prose, tool arguments, raw conversation IDs, and raw absolute paths. The popup opens no network listener and adds no usage totals to Discord.

## Build the GPUI window

Windows release builds require the Windows SDK shader compiler `fxc.exe`. Make it available on PATH or set `GPUI_FXC_PATH` to its full path before building. GPUI uses Direct3D for the native popup.

If `where.exe fxc.exe` returns more than one path, set `GPUI_FXC_PATH` to one full executable path. GPUI 0.2.2 does not choose a single compiler from multiple PATH matches.
