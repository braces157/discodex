# Architecture

Discodex is a small native Rust application with an event-driven worker and a Windows tray UI.

## Native usage dashboard

`src/dashboard/` renders the frameless GPUI popup (`--usage`), a movable, resizable `WindowKind::Normal` desktop window (`--workbench`), or the non-activating top-edge Dynamic Island HUD (`--hud` / `--hud --peek`) in a separate process, each guarded by its own Windows named mutex (`Local\Discodex.Usage.Popup`, `Local\Discodex.Workbench`, `Local\Discodex.Hud`). `src/hud_sensor.rs` runs a low-overhead Win32 bezel dwell sensor inside the tray worker (suppressing during fullscreen apps and mouse drags) to summon `--hud` on demand without leaving an always-on overlay window at rest. The existing Win32 tray and presence worker retain their event loop. Closing any GPUI window leaves the tray running.

`mod.rs` owns the main window: the current page, reloading, keys, and the title bar. Each page has its own file (`live_tab.rs`, `usage_tab.rs`, `projects_tab.rs`, `discord_tab.rs`, `settings_tab.rs`). `model.rs` turns usage data into what the pages draw, so its numbers can be tested without a window. `presence.rs` reads and writes `config.toml`. See [DESIGN.md](../DESIGN.md) for the look.

`src/live_agents.rs` tracks currently active rich sessions from `ActivityState`, persists metadata-only snapshots atomically to `%APPDATA%\Discodex\live-agents.json` with a two-day alert history for the **Live** and **Settings** pages and `--live --json` CLI, and detects completed runs exceeding `notifications.min_duration_secs` to trigger native Win32 `Shell_NotifyIconW` (`NIF_INFO`) tray balloon notifications via `src/tray.rs`.

`src/cli_stats.rs` serves headless `--stats`, `--live --json`, `--projects --json`, and `--sessions --json` queries directly from the warm cache (falling back to a local `UsageScanner` scan if needed) without starting GPUI.

`src/usage/` (`mod.rs`, `types.rs`, `discovery.rs`, `project.rs`, `store.rs`, `aggregate.rs`, `pricing.rs`, `parsers/`) reads numeric AI coding harness session metadata and reconciles cumulative counters across all four periods (`Last 24h`, `7 days`, `30 days`, `All`) in a single pass. This reader is separate from transient presence state, which intentionally retains only recent activity. `store.rs` maintains a local SQLite index (`%APPDATA%\Discodex\discodex.db`, WAL mode) keyed by opaque source digests and file/WAL fingerprints for zero-reparse cold starts, worktree-aware local project rollups (`project.rs`), and explicit user-triggered archive snapshots (**Save now** / **Clear**) that retain history across source log deletion without double-counting live sessions.

`src/usage_cache.rs` runs a low-priority background preloader thread inside the tray process so `UsageScanner` stays warm and pre-populates `%APPDATA%\Discodex\usage-cache.json` (scoped by an opaque 128-bit digest of source roots and rate overrides, and rotated across midnight). When the popup opens, it renders from this cache on frame zero, switches periods instantaneously in memory, and receives incremental updates through a scope-isolated Windows named event and atomic cache replacement. Standalone `--usage` runs fall back to an in-process scanner thread if the tray is not running. A bundled official price catalog supplies base-rate estimates, with exact custom provider/model overrides. See [Track model usage](USAGE.md) for accounting semantics, coverage, and pricing limitations.

## Data flow

```text
Supported AI session logs ──┐
                             ├─> provider + event normalization ─> activity state ─> Discord IPC
Focused Windows app ────────┘
                                       │
                                       └─> tray status
```

Provider normalization reduces raw records to activity fields. The final publishing boundary then applies privacy controls to those fields before constructing Discord activity.

## Modules

### `src/main.rs`

Owns startup, configuration, filesystem subscriptions, tray commands, publishing, and status. One worker thread connects ingestion and scheduling.

### `src/ingestion.rs`

Owns provider sources, tail offsets, document deduplication, database cursors, bootstrap history, and polling. Read observations retain the source root and actual store path because registry-based providers can use databases outside their registry folder.

### `src/scheduling.rs`

Owns focused-provider dwell and hold, store and Aider polling deadlines, Discord retry and refresh deadlines, and test presence expiry. Session-only providers remain visible to diagnostics without receiving focused-app fallback presence.

### `src/diagnostics.rs`

Builds local text snapshots from ingestion observations, provider activity, filesystem access probes, watch status, and Discord state. A readable database does not prove adapter schema compatibility. Document and database history uses the time Discodex observed it.

### `src/provider.rs`

Defines supported AI providers, display names, executable/window recognition, the kind of store every provider uses, rich session roots, and session-log matching.

### `src/sources/`

One module per harness. Each adapter turns its records into normalized events. Shared parsers can extract reasoning headings, which remain private unless explicitly enabled at the publishing boundary.

- `src/sources/mod.rs` dispatches to the module of a provider, opens provider databases for reading, and reads the columns of a row.
- A module of an append-only harness implements `parse_line`.
- A module of a harness that rewrites a document implements `parse_document` and reports only the records that were not seen before.
- A module of a database-backed harness implements `databases` and `poll`.

### `src/events.rs`

Parses supported provider event formats into normalized events such as task start, thinking, tool activity, completion, and terminal candidates. Tool data is classified into safe human-readable activity labels. It also holds the shared helpers that the modules of `src/sources/` use to classify a tool, to reduce a file path to its basename, to infer a language, and to turn a workspace path into its folder name.

### `src/state.rs`

Maintains per-session state, prioritizing running tools and then recent log activity without considering window focus. It also debounces terminal events and discards stale sessions restored at startup.

### `src/foreground.rs`

Reads the active Windows process/window and returns only provider recognition needed for the compatibility detector.

### `src/watcher.rs`

Implements append-only JSONL tailing and recursive discovery of recent session files.

DeepSeek Harness v4 logs can contain concatenated Zstandard frames. The tailer advances by complete compressed frames, validates checksums, and retries partial trailing writes without replaying earlier events.

### `src/discord.rs`

Owns Discord IPC connection state and the last IPC error. It applies privacy settings before comparing cached presence and constructing the final Discord activity. The activity builder also enforces privacy independently for payload tests.

### `src/tray.rs`

Implements the native Windows notification-area icon and menu.

### `src/config.rs`

Loads and saves `%APPDATA%\Discodex\config.toml` and manages the per-user Windows startup registry entry.

### `src/instance.rs`

Uses a named Windows mutex so only one Discodex process runs per user session.

### `src/usage_cache.rs`

Runs the tray process's low-priority usage preloader, debounces session-directory changes, ignores Discodex's own config/log/cache writes, and persists atomic metadata-only multi-period cache snapshots for zero-wait popup opening.

## Store kinds

Harnesses expose their activity in different shapes, and each shape needs its own ingestion path:

- `SessionStore::LogFiles` – append-only, newline-delimited files that are tailed incrementally.
- `SessionStore::JsonLineSnapshot` – a file that appends a snapshot of the whole conversation for every change. The file is re-read and only new records are applied.
- `SessionStore::JsonFiles` – a document that is rewritten in place. The document is re-read and only new records are applied.
- `SessionStore::Sqlite` – a database that is polled for newly written rows. The session key of a row is the conversation it belongs to, so parallel conversations stay separate.

## Reliability behavior

- Filesystem changes are event-driven through `notify`.
- Rewritten session documents are re-read on every change and on a timer, so a write that lands in the middle of a rewrite is not lost.
- Provider databases are polled with a busy timeout and are never locked for writing.
- Discord reconnects are retried after transient failures.
- Active presence is periodically health-checked.
- Session terminal messages are debounced to avoid clearing presence between closely spaced events.
- Old incomplete sessions are discarded during startup restoration.
- Explorer restarts are handled by re-adding the tray icon.
