<div align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="site/assets/discodex-on-dark.svg" />
    <img src="site/assets/discodex.svg" alt="Discodex logo" width="88" height="88" />
  </picture>
  <h1>Discodex</h1>
  <p><strong>Live AI agent tracking, notifications, and local usage analytics for Windows.</strong></p>

  <p>
    <a href="https://github.com/braces157/discodex/actions/workflows/ci.yml"><img src="https://github.com/braces157/discodex/actions/workflows/ci.yml/badge.svg" alt="CI" /></a>
    <a href="https://github.com/braces157/discodex/releases/latest"><img src="https://img.shields.io/github/v/release/braces157/discodex?color=fc4b15&labelColor=1b1c19" alt="Latest Release" /></a>
    <a href="https://braces157.github.io/discodex/"><img src="https://img.shields.io/badge/website-live-1b1c19?labelColor=1b1c19&color=fc4b15" alt="Website" /></a>
    <img src="https://img.shields.io/badge/platform-Windows%2010%20%7C%2011-0078D4?logo=windows11&logoColor=white" alt="Windows 10 / 11" />
    <img src="https://img.shields.io/badge/rust-1.89%2B-000000?logo=rust&logoColor=white" alt="Rust 1.89+" />
  </p>

  <p>
    <a href="#highlights">Highlights</a> &middot;
    <a href="#usage-dashboard--presence-priority">Usage &amp; Presence</a> &middot;
    <a href="#provider-support">Providers</a> &middot;
    <a href="#installation">Install</a> &middot;
    <a href="#privacy">Privacy</a> &middot;
    <a href="#documentation">Docs</a>
  </p>
</div>

---

Discodex is a Windows tray app for following AI coding agents. Hover at the top of your screen to check progress, see who needs input, and get notified when a run finishes. Open Workbench to explore session history, cache savings, and estimated API costs.

The app runs locally without an account or telemetry. Optional **Discord Rich Presence** can show up to two activities. Normal activity excludes prompts, responses, raw commands, full paths, tool output, window titles, and usage totals.

<p align="center">
  <img src="site/assets/screenshots/top-bar.png" alt="Top-edge popup showing two T3 Code agents working" width="440" />
  <br />
  <img src="site/assets/screenshots/wb-live.png" alt="Live agents in the Windows Workbench with step checklists and recent completions" width="820" />
  <br />
  <sub>Live Agents in Workbench with sample sessions</sub>
</p>

<p align="center">
  <a href="site/assets/screenshots/wb-overview.png">Overview</a> &middot;
  <a href="site/assets/screenshots/wb-projects.png">Projects</a> &middot;
  <a href="site/assets/screenshots/wb-sessions.png">Sessions</a> &middot;
  <a href="site/assets/screenshots/wb-budgets.png">Budgets</a>
</p>

## Highlights

| Capability | What it does |
| --- | --- |
| **43 provider targets** | Combines **23 rich session adapters** (project, language, current file basename, phase, elapsed time), **19 focused-app fallbacks**, and **1 activity-only adapter** across **32 providers**. |
| **Dual Discord Rich Presence** | Publish up to **2 simultaneous Rich Presences** (*Playing* + *Watching*) with automatic ranking or custom visual **Presence Priority** controls in the GPUI popup (`discodex --presence`). |
| **Native GPUI cockpit, HUD &amp; Workbench** | Click the tray icon for a preloaded Compact/Wide popup, hover over the top-center status bar to open the **Dynamic Island HUD** (`--hud`), or open a resizable desktop **Workbench** (`--workbench`) with **Live Agents**, **Overview**, **Projects**, **Sessions**, **Budgets**, and **Presence** across **17 harnesses**. |
| **Live alerts &amp; scriptable CLI** | Native Windows tray balloon notifications when long agent runs finish (`min_duration_secs`), plus headless `--stats`, `--live --json`, `--projects --json`, and `--sessions --json` CLI output for status bars and scripts. |
| **Privacy by design** | Strips conversation content, paths, commands, and tool output before anything reaches local Discord IPC. Reasoning headings require explicit opt-in. |
| **Unified provider artwork** | 32 provider marks rebuilt onto a consistent 512px plate and hosted from this repository—no mismatched external hotlinks. |
| **Zero-dependency footprint** | Single native Windows `.exe` with automatic Discord reconnection, Explorer tray recovery, startup toggle, and CLI lifecycle controls. |
| **Built-in diagnostics** | One-click local snapshot of detected providers, store access, watcher state, dual-presence slots, and Discord connection health without exposing paths or session contents. |

## Usage Dashboard &amp; Presence Priority

Click the Discodex tray icon—or run `discodex --usage`, `discodex --usage --wide`, or `discodex --presence` standalone—to open the preloaded native **GPUI** cockpit tracking local usage across **17 harnesses**:

> **Codex** (including `.jsonl.zst` archives) &middot; **Claude Code** &middot; **Google Antigravity** &middot; **DeepSeek Harness** &middot; **Gemini CLI** &middot; **Qwen Code** &middot; **OpenCode** &middot; **Kilo Code** &middot; **Factory Droid** &middot; **GitHub Copilot CLI** &middot; **Junie** &middot; **Cline** &middot; **Roo Code** &middot; **Zed** &middot; **Crush** &middot; **Aider** &middot; **ZCode**

<p align="center">
  <img src="assets/screenshots/usage-dashboard-wide.png" alt="Discodex GPUI Usage Dashboard (Wide Cockpit)" width="820" />
</p>

| Compact Usage Popup (`discodex --usage`) | Presence Priority &amp; Dual Presence (`discodex --presence`) |
| :---: | :---: |
| <img src="assets/screenshots/usage-dashboard-compact.png" alt="Discodex Compact Usage Popup" width="400" /> | <img src="assets/screenshots/presence-priority.png" alt="Discodex Presence Priority and Dual Presence Settings" width="400" /> |

- **Top-Edge Dynamic Island HUD (`--hud`)** shows a slim, click-through bar with up to six agent segments. Green means running, amber means planning, cyan means waiting, and pulsing blue means an agent needs input. The bar turns gray when idle. Hover over the bar to see agent details and step checklists. The bar hides during fullscreen apps and window drags. Toggle **Top-Edge HUD** in the tray or use `[hud]` in `config.toml`.
- **Theme** in the dashboard or Workbench opens a color picker with 15 matching pets. Hover to preview, then click to save. You can also press **T**, use the arrow keys, and press **Enter** to save or **Esc** to cancel. The tray menu includes the same themes.
- **HUD pet** appears only inside the compact and expanded popups and follows the highest-priority agent. Amber pairs with Sunny the tabby by default. Use the tray's **HUD pet** menu to override the pet until you pick another theme, choose **Match theme** to restore the pairing, or select **Off** to keep pets hidden across themes.
- **Live Agents &amp; completion alerts:** Switch to **Live** (`--live`) to watch currently active agents (phase including `Needs input` approval waits, project, file, live step progress, elapsed timer) and recently completed runs, with native Windows tray balloon alerts and optional HUD auto-peek when runs finish or wait on you.
- **Budgets, burn-rate forecast &amp; Plan ROI:** Switch to **Budgets** (`--budgets`) to configure Daily/Weekly/Monthly soft caps, inspect 30-day spend forecasts, and compare flat-rate subscription plans (`[[subscriptions]]`) against 30-day Standard API base-rate value.
- **Resizable Workbench &amp; scriptable CLI:** Launch a movable, resizable desktop window via tray **Open Workbench**, the popup header button, or `discodex --workbench`, or query usage/live agents from scripts with `--stats [--period 24h|7d|30d|all] [--json]`, `--live --json`, `--projects --json`, and `--sessions --json`.
- **Compact &amp; wide cockpit:** Toggle between the compact tray popup and a two-column analytics cockpit (`w`) featuring KPI sparklines, cache-savings telemetry, `12-Week` streak &amp; `Peak Hours` heatmaps, `Token Mix` donut, and click-to-expand model rows.
- **Projects, Sessions & local SQLite index:** Switch to **Projects** (`--projects`) to inspect worktree-rolled-up spend, tokens, and cache efficiency per repo, click any project to drill into its **Sessions** (`--sessions`) with expandable per-session telemetry drawers, and use the footer **Save** / **Purge** controls to snapshot history in `%APPDATA%\Discodex\discodex.db` so it survives harness log rotation.
- **Dual Presence &amp; visual priority:** Switch to the **Presence** tab to toggle `1 App` / `2 Apps` simultaneous Rich Presence and pin custom provider display priority across all 32 providers without hand-editing TOML.
- **Normalized totals &amp; instant preload:** Cached input and reasoning output are normalized to inclusive totals once across every store format (JSONL, Zstandard, JSON, Markdown, SQLite + `-wal`), and a background tray preloader caches all four periods locally so the popup opens instantly.
- **Interactive filters &amp; charts:** Filter hero cards, interactive `Area`, `Bar`, or `Dots` charts (`c` — `Tokens`, `Cost`, `Calls`; `Total` vs `Providers`; hover to inspect &amp; drag to compare ranges; rolling `24h` hourly on `Last 24h`), heatmaps, and sortable model rows by time period (`Last 24h`, `7d`, `30d`, `All`) and provider.
- **Automatic official pricing:** Bundles a Standard API base-rate catalog covering OpenAI, Claude, Google Gemini, DeepSeek, Qwen, and GLM (including effort-suffixed model fallback), preserving known priced spend with a `*` partial indicator when a bucket mixes priced and unpriced models. Override any rate in `%APPDATA%\Discodex\usage-rates.toml`.
- **100% local:** Opens no network listener, makes no API calls, and never sends usage totals or costs to Discord.

See [docs/USAGE.md](docs/USAGE.md) for full details on storage schemas, pricing sources, normalization rules, and custom rate overrides.

## Provider Support

Discodex pairs **rich local session adapters** (reading structured local logs and SQLite stores) with **focused-app detection** for broad compatibility across editors, terminals, and web apps.

- **23 Rich session adapters:** OpenAI Codex, Claude Code, Google Antigravity, DeepSeek Harness, Gemini CLI, Qwen Code, GitHub Copilot CLI, Factory Droid, Kiro, Cursor, Windsurf / Cascade, Junie (JetBrains), Aider, Cline, Roo Code, Continue, Block Goose, Charm Crush, OpenCode, Zed, Kilo Code, T3 Code, ZCode.
- **19 Focused-app targets:** ChatGPT, Claude, Google Gemini, Cursor, Windsurf, Trae, Kiro, Zed AI, OpenCode, Aider, GitHub Copilot, Cline, Roo Code, Continue, Perplexity, Microsoft Copilot, Poe, T3 Code, ZCode.
- **1 Activity-only adapter:** Sourcegraph Amp.

<details>
<summary><strong>View full 43-target provider matrix</strong></summary>

| Provider | Detection source | Detail level |
| --- | --- | --- |
| OpenAI Codex | Local session JSONL / `.jsonl.zst` | Rich |
| Claude Code | Local session JSONL | Rich |
| Google Antigravity | Local session JSONL | Rich |
| DeepSeek Harness | Local JSONL / Zstandard session logs | Rich |
| Gemini CLI | Local JSON / JSONL session logs | Rich |
| Qwen Code | Local JSONL session logs | Rich |
| GitHub Copilot CLI | Local JSONL session events | Rich |
| Factory Droid | Local JSONL / settings session logs | Rich |
| Kiro | Local JSONL session transcripts | Rich |
| Cursor | Local JSONL agent transcripts | Rich |
| Windsurf / Cascade | Local JSONL transcripts | Rich |
| Junie (JetBrains) | Local JSONL session events | Rich |
| Aider | Local Markdown transcript | Rich |
| Cline | Local JSON session documents | Rich |
| Roo Code | Local JSON session documents | Rich |
| Continue | Local JSON session documents | Rich |
| Block Goose | Local SQLite session database | Rich |
| Charm Crush | Local SQLite session database | Rich |
| OpenCode | Local SQLite session database | Rich |
| Zed | Local SQLite thread database | Rich |
| Kilo Code | Local SQLite session database | Rich |
| T3 Code | Local SQLite orchestration database | Rich |
| ZCode | Local SQLite session & usage database | Rich |
| Sourcegraph Amp | Local JSONL thread log | Activity only |
| ChatGPT | Focused app / window | Standard |
| Claude | Focused app / window | Standard |
| Google Gemini | Focused app / window | Standard |
| Cursor | Focused app / window | Standard |
| Windsurf | Focused app / window | Standard |
| Trae | Focused app / window | Standard |
| Kiro | Focused app / window | Standard |
| Zed AI | Focused app / window | Standard |
| OpenCode | Focused app / window | Standard |
| Aider | Focused app / window | Standard |
| GitHub Copilot | Focused app / window | Standard |
| Cline | Focused app / window | Standard |
| Roo Code | Focused app / window | Standard |
| Continue | Focused app / window | Standard |
| Perplexity | Focused app / window | Standard |
| Microsoft Copilot | Focused app / window | Standard |
| Poe | Focused app / window | Standard |
| T3 Code | Focused app / window | Standard |
| ZCode | Focused app / window | Standard |

</details>

See [docs/PROVIDERS.md](docs/PROVIDERS.md) for detection internals and [docs/ARTWORK.md](docs/ARTWORK.md) for the provider artwork pipeline.

## Installation

### Download a release (recommended)

1. Download `discodex.exe` from the [latest GitHub release](https://github.com/braces157/discodex/releases/latest).
2. Run `discodex.exe`—no installer required. Discodex creates its config automatically and settles into the Windows tray.
3. Keep Discord Desktop running; Discodex connects and reconnects automatically.

Only one Discodex tray instance runs per Windows session.

### Build from source

**Requirements:**
- Windows 10 or Windows 11
- Rust **1.89** or newer
- Windows SDK shader compiler `fxc.exe` on `PATH` or via `GPUI_FXC_PATH` *(if `where.exe fxc.exe` returns multiple paths, set `GPUI_FXC_PATH` to a single full executable path—GPUI 0.2.2 otherwise treats combined output as one executable)*
- Discord Desktop for Rich Presence output

```powershell
git clone https://github.com/braces157/discodex.git
cd discodex
cargo test
cargo build --release
```

The release binary is written to `target\release\discodex.exe`. To embed custom primary/secondary Discord application IDs at build time:

```powershell
$env:DISCODEX_DISCORD_APPLICATION_ID = "YOUR_PRIMARY_APPLICATION_ID"
$env:DISCODEX_SECONDARY_DISCORD_APPLICATION_ID = "YOUR_SECONDARY_APPLICATION_ID" # optional, for dual presence
cargo build --release
```

### CLI &amp; lifecycle management

Run from the download directory (or use `discodex` directly after `tools/discodex.ps1 install` adds it to `PATH`):

```powershell
.\discodex.exe --usage          # Open the GPUI Usage Dashboard (add --wide, --live, --projects, --sessions, or --budgets)
.\discodex.exe --workbench      # Open the resizable desktop Workbench window
.\discodex.exe --presence       # Open Presence Priority & Dual Presence settings
.\discodex.exe --stats --json   # Headless usage summary (supports --period 24h|7d|30d|all, --live, --projects, --sessions)
.\discodex.exe --diagnostics    # Print a standalone local diagnostics snapshot
.\discodex.exe --restart        # Cleanly restart (alias: --replace)
.\discodex.exe --quit           # Stop the running tray instance (alias: --stop)
```

You can also manage local builds and installs with `tools/discodex.ps1`:
- `start | stop | restart | status` — control the tray process
- `deploy` — build and install from a checkout
- `install` — configure Start Menu and `PATH` integration for an installed binary

## Tray Controls &amp; Configuration

Right-click the tray icon to toggle presence, **Usage Dashboard**, **Open Workbench**, **Presence Priority...**, **Test Presence**, **Show 2 Presences**, focused-app fallback, startup with Windows, privacy switches (**Share reasoning**, **Show project names**, **Show file names**), **Diagnostics**, **Open Config**, **Restart**, and **Exit**.

Configuration lives at `%APPDATA%\Discodex\config.toml`:

```toml
discord_application_id = ""
secondary_discord_application_id = ""
enabled = true
start_with_windows = false
foreground_detection = true
dual_presence = true
provider_priority = []

[privacy]
share_reasoning = false
show_project_names = true
show_file_names = true
```

- `share_reasoning` is **off by default** (including across upgrades).
- Hiding project or file names also suppresses opted-in reasoning headings so names cannot leak indirectly.
- Setting `discord_application_id` or `secondary_discord_application_id` overrides the build-time defaults; leave empty to use the embedded IDs. Dual presence requires two distinct Application IDs and falls back cleanly to 1 slot otherwise.

See [docs/CONFIGURATION.md](docs/CONFIGURATION.md) for every setting.

## Privacy

Discodex enforces a strict boundary between local session inspection and what reaches local Discord IPC:

| May be sent to Discord | Never leaves your machine |
| --- | --- |
| Provider name &amp; artwork | Prompts &amp; assistant responses |
| Workspace folder name *(toggleable)* | Full file paths &amp; environment variables |
| Current file basename *(toggleable)* | Raw shell commands, tool args &amp; tool output |
| Inferred language / framework | Window titles &amp; browser URLs |
| Normalized activity label, phase &amp; elapsed time | Session contents &amp; account identifiers |
| Opted-in reasoning heading *(off by default)* | Usage totals, token counts &amp; API cost estimates |

Read the full privacy model in [docs/PRIVACY.md](docs/PRIVACY.md).

## Documentation

| Guide | Topic |
| --- | --- |
| [docs/USAGE.md](docs/USAGE.md) | GPUI usage dashboard, 17 harnesses, normalization, pricing catalog &amp; overrides |
| [docs/PROVIDERS.md](docs/PROVIDERS.md) | Rich session adapters vs. focused-app detection across all 43 targets |
| [docs/PRIVACY.md](docs/PRIVACY.md) | Data boundary, opt-in controls, and threat model |
| [docs/CONFIGURATION.md](docs/CONFIGURATION.md) | Runtime TOML settings, environment variables, and diagnostics |
| [docs/INSTALLATION.md](docs/INSTALLATION.md) | Release installation, Windows startup, and building from source |
| [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) | Crate layout, ingestion, scheduling, and Discord IPC flow |
| [docs/ARTWORK.md](docs/ARTWORK.md) | 512px provider mark set and rebuild pipeline |
| [docs/TROUBLESHOOTING.md](docs/TROUBLESHOOTING.md) | Common Discord IPC, tray, and build issues |
| [CONTRIBUTING.md](CONTRIBUTING.md) · [SECURITY.md](SECURITY.md) · [CHANGELOG.md](CHANGELOG.md) | Contributing guidelines, security policy, and release history |

## Development

Run the full CI verification suite locally before opening a pull request:

```powershell
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release
```
