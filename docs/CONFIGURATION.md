# Configuration

Discodex stores per-user settings at:

```text
%APPDATA%\Discodex\config.toml
```

The file is created automatically on first launch and reloaded when it changes.

## Default configuration

```toml
discord_application_id = ""
secondary_discord_application_id = ""
enabled = true
start_with_windows = false
foreground_detection = true
dual_presence = true
provider_priority = []
animate_window = true

[privacy]
share_reasoning = false
show_project_names = true
show_file_names = true

[notifications]
notify_on_complete = true
min_duration_secs = 30
sound_on_complete = true
alert_on_input = true
sound_on_input = true

[hud]
enabled = true
hover_delay_ms = 240
auto_peek = true

[budgets]
# daily_usd = 25.0
# weekly_usd = 150.0
# monthly_usd = 500.0

# [[subscriptions]]
# name = "Claude Max"
# provider = "claude-code"
# monthly_usd = 200.0
```

## Settings

### `discord_application_id`

Optional runtime override for the primary Discord Developer application ID used by Rich Presence (Slot #1).

- Empty: use the ID embedded in the executable at build time.
- Numeric value: override the embedded ID for this machine.

Discord application IDs are public identifiers. Do not put bot tokens or OAuth client secrets in this field.

### `secondary_discord_application_id`

Optional runtime override for the second Discord Developer application ID used by Slot #2 when `dual_presence = true`.

- Empty: use the secondary ID embedded in the executable at build time.
- Numeric value: override the embedded secondary ID for this machine (must differ from `discord_application_id`, because Discord merges simultaneous Rich Presences that share one Application ID). Slot #2 publishes as Discord's *Watching* activity type alongside Slot #1 (*Playing*) so Discord Desktop renders both cards simultaneously.

### `dual_presence`

Controls whether Discodex publishes up to 2 simultaneous Rich Presences when 2 distinct AI apps are active.

- `true` (default): use up to 2 IPC connections when a distinct `secondary_discord_application_id` is configured; falls back cleanly to 1 slot otherwise.
- `false`: always publish at most 1 Rich Presence.

Can also be toggled from the tray menu (**Show 2 Presences**) or the **Discord** page.

### `provider_priority`

Optional ordered list of provider slugs (e.g. `["t3-code", "codex", "claude-code", "cursor"]`) or display names controlling which active apps fill Slot #1 (Primary) and Slot #2 (Secondary).

- Empty (default): automatic ordering (T3 Code orchestration, then running tools, then most recent activity; rich sessions before focused-app fallback).
- Non-empty: listed providers always rank ahead of unlisted providers in the given order. Unlisted providers follow automatically.

Can be edited on the **Discord** page via tray **Presence Priority...** (or `discodex --presence`).

### `animate_window`

Controls motion in the main window. Motion also stops when Windows animations are off or the window is not in use.

- `true` (default): pets and charts move.
- `false`: everything stays still.

Can also be changed on the **Settings** page.

### `enabled`

Controls whether Discodex publishes activity to Discord.

- `true`: presence is enabled.
- `false`: presence is cleared and no activity is published.

The tray menu can toggle this setting.

### `start_with_windows`

Controls per-user startup registration.

- `true`: Discodex starts when the current Windows user signs in.
- `false`: the startup entry is removed.

The tray menu can toggle this setting.

### `foreground_detection`

Controls the compatibility detector for AI apps, browser tabs, and IDE panels.

- `true`: inspect the focused executable and locally match known product names in its window title.
- `false`: disable focused-app detection while keeping rich Codex and Claude Code session tracking active.

No window title is stored or sent to Discord.

### `[privacy]`

| Setting | Default | Behavior |
| --- | --- | --- |
| `share_reasoning` | `false` | Opt in to publishing extracted reasoning headings. These headings can contain private text. |
| `show_project_names` | `true` | Include the workspace folder name. |
| `show_file_names` | `true` | Include the current file basename. |

Hiding project or file names also suppresses reasoning, even when `share_reasoning` is enabled. A heading can repeat those names. Provider, language, normalized activity, and elapsed time remain visible.

All three settings have tray controls. Changes apply to current presence, tray status, and new presence log entries. They do not erase older log entries or information previously published to Discord.

During reload, omitted fields retain their current values. An empty or partially saved file cannot restore hidden names. To change a setting, set its value explicitly. On first launch, omitted fields use the defaults above.

### `[notifications]`

| Setting | Default | Behavior |
| --- | --- | --- |
| `notify_on_complete` | `true` | Show a local Windows tray balloon notification when a long-running rich agent session finishes. Can also be changed on the **Settings** page. |
| `min_duration_secs` | `30` | Minimum run duration in seconds before a completed session triggers a notification or the top bar popup. |
| `sound_on_complete` | `true` | Play a sound with the top bar popup when a run finishes. Needs `hud.sound`. |
| `alert_on_input` | `true` | Open the top bar popup when an agent needs you. Needs `hud.enabled` and `hud.auto_peek`. |
| `sound_on_input` | `true` | Play a sound with that popup. Needs `hud.sound`. |

### `[hud]`

| Setting | Default | Behavior |
| --- | --- | --- |
| `enabled` | `true` | Enable the top-edge bezel dwell sensor for the Dynamic Island HUD (`--hud`). Can also be toggled from the tray menu (**Top-Edge HUD**). |
| `hover_delay_ms` | `240` | How long (in milliseconds, clamped to `120..=2000`) the cursor must rest on the top-center monitor bezel before the HUD glides down. |
| `auto_peek` | `true` | Briefly glide down a non-activating 3-second peek when a run finishes (honoring `notifications.min_duration_secs`, even when tray balloons are disabled) or enters `Needs input`. Suppressed automatically during fullscreen apps or mouse drags. |

### `[budgets]`

Optional soft-cap thresholds (`daily_usd`, `weekly_usd`, `monthly_usd`) shown on the **Usage** page for the matching period. All values are local-only Standard API base-rate estimates in USD and can be adjusted or cleared directly from the UI.

### `[[subscriptions]]`

Optional array of flat-rate coding plans (`name`, `provider` slug, `monthly_usd`) used under **Models and plans** on the **Usage** page to calculate 30-day Plan ROI multipliers against Standard API base-rate equivalents. Can be added from presets or removed there.

## Build-time application ID

Release builders can provide an application ID through:

```powershell
$env:DISCODEX_DISCORD_APPLICATION_ID = "YOUR_PRIMARY_APPLICATION_ID"
$env:DISCODEX_SECONDARY_DISCORD_APPLICATION_ID = "YOUR_SECONDARY_APPLICATION_ID"
cargo build --release
```

If the environment variable is absent, the build script can use a valid `discord_application_id` from the local runtime config. Otherwise it falls back to the repository's default shared application ID.

At runtime, a non-empty config value always takes precedence over the embedded value.

