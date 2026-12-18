//! Top-Edge Dynamic Island HUD (`--hud` / `--hud --peek`).
//!
//! The click-through strip at the top of the active monitor shows one colored
//! segment per visible agent. Dwelling at the edge widens the strip and opens
//! the HUD without stealing focus. Fullscreen apps and drags hide the strip.

use std::{
    collections::BTreeSet,
    f32::consts::{FRAC_PI_2, PI, TAU},
    io,
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

use gpui::{
    AnyElement, App, Application, Bounds, Context, FocusHandle, FontWeight, IntoElement,
    KeyDownEvent, MouseButton, ObjectFit, PathBuilder, Pixels, Point, Render, RenderImage, Timer,
    TitlebarOptions, Window, WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions,
    canvas, div, img, point, prelude::*, px, rgb, rgba, size,
};

use super::{
    chart_math::SpringState,
    format::{format_cost, format_relative_time},
    theme::{Assets, FONT_ICON, FONT_UI, provider_display, with_alpha},
    window::{
        HudMonitor, HudPeekEvent, HudSuppressionSignal, acquire_hud_mutex, configure_hud_window,
        cursor_bezel_state, hud_suppression_signal, is_any_mouse_button_down,
        is_cursor_near_island, is_hud_suppressed, is_primary_mouse_down, position_hud_window,
        set_hud_visible, show_workbench,
    },
};
use crate::{
    appearance::Theme,
    config::{AppConfig, HudSettings},
    events::{StepItem, StepStatus, StepSummary},
    hud_pet::Animation,
    hud_sensor::EdgeDwellTracker,
    live_agents::{
        self, CompletedAgentEntry, LiveAgentEntry, LiveAgentSnapshot, format_duration_short,
    },
    usage_cache,
};

const HUD_WINDOW_W: f32 = 424.0;
const HUD_RESTING_WIN_H: f32 = 10.0;
const HUD_BAR_W: f32 = 76.0;
const HUD_BAR_H: f32 = 6.0;
const HUD_BAR_TOP: f32 = 1.0;
const HUD_BAR_HOVER_W: f32 = 122.0;
const HUD_COMPACT_WIN_H: f32 = 52.0;
const HUD_COMPACT_H: f32 = 36.0;
const HUD_EXPANDED_W: f32 = 396.0;
const HUD_TOP_REST_Y: f32 = 4.0;
const HUD_TOP_HIDDEN_Y: f32 = -42.0;
const HUD_LEAVE_GRACE_MS: u64 = 260;
const HUD_AUTO_PEEK_MS: u64 = 4_000;
const HUD_RECENT_DONE_WINDOW_MS: i64 = 12_000;
const HUD_REFRESH_INTERVAL_MS: u64 = 500;
const HUD_CONFIG_REFRESH_MS: u64 = 3_000;
const HUD_SUPPRESS_POLL_MS: u64 = 250;
const HUD_SUPPRESS_ONSET_MS: i64 = 200;
const HUD_RESTING_TICK_MS: u64 = 100;
const HUD_RESTING_PULSE_MS: u64 = 200;
const HUD_MAX_VISIBLE_AGENTS: usize = 6;
const HUD_MAX_EXPANDED_H: f32 = 540.0;

const HUD_BG: u32 = 0x0E0E11;
const HUD_PILL_BG: u32 = 0x1A1A20;
const HUD_PILL_HOVER: u32 = 0x24242C;
const HUD_STEPS_BG: u32 = 0x15151A;
const HUD_DIVIDER: u32 = 0xFFFFFF0F;
const HUD_TEXT_PRIMARY: u32 = 0xFAFAFA;
const HUD_TEXT_SECONDARY: u32 = 0x9898A4;
const HUD_TEXT_MUTED: u32 = 0x6C6C78;

const COLOR_RUN: u32 = 0x3EE08F;
const COLOR_PLAN: u32 = 0xF5B74A;
const COLOR_INPUT: u32 = 0x7AA2FF;
const COLOR_INPUT_TEXT: u32 = 0x8FB3FF;
const COLOR_WAITING: u32 = 0x5EC4D4;
const COLOR_IDLE: u32 = 0x8E8E93;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HudKind {
    Input,
    Done,
    Run,
    Plan,
    Waiting,
    Idle,
}

impl HudKind {
    fn from_phase(phase: &str) -> Self {
        match phase {
            "Needs input" => Self::Input,
            "Running tools" => Self::Run,
            "Waiting" => Self::Waiting,
            _ => Self::Plan,
        }
    }

    fn status_label(self) -> &'static str {
        match self {
            Self::Input => "Needs input",
            Self::Done => "Done",
            Self::Run => "Running",
            Self::Plan => "Planning",
            Self::Waiting => "Waiting",
            Self::Idle => "Idle",
        }
    }

    fn accent(self) -> u32 {
        match self {
            Self::Input => COLOR_INPUT,
            Self::Done | Self::Run => COLOR_RUN,
            Self::Plan => COLOR_PLAN,
            Self::Waiting => COLOR_WAITING,
            Self::Idle => COLOR_IDLE,
        }
    }
}

#[derive(Clone, Debug)]
struct HudAgentRow {
    id: String,
    provider_slug: String,
    provider_name: String,
    project: String,
    subline: String,
    kind: HudKind,
    elapsed_ms: u64,
    steps: Vec<StepItem>,
}

impl HudAgentRow {
    fn from_active(entry: &LiveAgentEntry, now_ms: i64) -> Self {
        let elapsed_ms = if entry.started_at_ms > 0 {
            now_ms.saturating_sub(entry.started_at_ms).max(0) as u64
        } else {
            0
        };
        let mut parts = vec![entry.activity.clone()];
        if let Some(file) = entry.current_file.as_deref().filter(|s| !s.is_empty()) {
            parts.push(file.to_string());
        }
        Self {
            id: entry.id.clone(),
            provider_slug: entry.provider_slug.clone(),
            provider_name: entry.provider_name.clone(),
            project: entry.project.clone(),
            subline: parts.join(" · "),
            kind: HudKind::from_phase(&entry.phase),
            elapsed_ms,
            steps: entry.steps.clone(),
        }
    }

    fn from_completed(entry: &CompletedAgentEntry) -> Self {
        let subline = match entry.agent.as_deref().filter(|s| !s.is_empty()) {
            Some(agent) => format!("Finished · {agent}"),
            None => "Finished run".to_string(),
        };
        Self {
            id: format!("done:{}:{}", entry.id, entry.completed_at_ms),
            provider_slug: entry.provider_slug.clone(),
            provider_name: entry.provider_name.clone(),
            project: entry.project.clone(),
            subline,
            kind: HudKind::Done,
            elapsed_ms: entry.duration_ms,
            steps: entry.steps.clone(),
        }
    }
}

#[derive(Clone, Debug)]
struct HudRecentItem {
    provider_slug: String,
    provider_name: String,
    project: String,
    subline: String,
    last_seen_ms: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HudMode {
    Resting,
    Compact,
    Expanded,
    Tucking,
}

/// Asymmetric debounce filter for resting HUD suppression.
/// Immediate fullscreen/presentation hides at once; transient candidates (`GUI_INMOVESIZE`,
/// `QUNS_BUSY`) must stay asserted for `HUD_SUPPRESS_ONSET_MS` so brief titlebar clicks or
/// single-sample shell glitches never blink the bar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct HudSuppressionFilter {
    hidden: bool,
    pending_since_ms: Option<i64>,
}

impl HudSuppressionFilter {
    fn update(&mut self, signal: HudSuppressionSignal, now_ms: i64) -> bool {
        if signal.immediate_fullscreen {
            self.pending_since_ms = None;
            self.hidden = true;
        } else if signal.transient_candidate {
            if !self.hidden {
                let start = *self.pending_since_ms.get_or_insert(now_ms);
                if now_ms.saturating_sub(start) >= HUD_SUPPRESS_ONSET_MS {
                    self.hidden = true;
                    self.pending_since_ms = None;
                }
            }
        } else {
            self.pending_since_ms = None;
            self.hidden = false;
        }
        self.hidden
    }

    fn reset(&mut self) {
        self.hidden = false;
        self.pending_since_ms = None;
    }

    fn is_pending_or_hidden(&self) -> bool {
        self.hidden || self.pending_since_ms.is_some()
    }
}

pub fn run_hud(peek: bool) -> Result<(), Box<dyn std::error::Error>> {
    let Some(_guard) = acquire_hud_mutex()? else {
        return Ok(());
    };
    let monitor = HudMonitor::for_cursor();
    let initial_h = if peek {
        HUD_COMPACT_WIN_H
    } else {
        HUD_RESTING_WIN_H
    };
    let initial_click_through = !peek;
    let error = Arc::new(Mutex::new(None));
    let result = error.clone();

    Application::new().run(move |cx: &mut App| {
        let (phys_x, phys_y, _, _) = monitor.top_center_rect(HUD_WINDOW_W, initial_h, 0.0);
        let bounds = Bounds::new(
            point(
                px(phys_x as f32 / monitor.scale),
                px(phys_y as f32 / monitor.scale),
            ),
            size(px(HUD_WINDOW_W), px(initial_h)),
        );
        // Use `WindowBackgroundAppearance::Opaque` (`ACCENT_DISABLED`) rather than
        // `Transparent` (`ACCENT_ENABLE_TRANSPARENTGRADIENT`) so Windows DWM does not
        // paint a tinted glass sheet behind the HWND; GPUI's DirectComposition swapchain
        // (`DXGI_ALPHA_MODE_PREMULTIPLIED`, cleared to `[0,0,0,0]`) supplies pure per-pixel alpha.
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            // Let Win32 calculate the client area for our borderless WS_POPUP.
            // With no titlebar options GPUI reserves resize margins even for a
            // fixed popup, clipping most of the resting strip at high DPI.
            titlebar: Some(TitlebarOptions {
                appears_transparent: false,
                ..Default::default()
            }),
            focus: false,
            show: true,
            kind: WindowKind::PopUp,
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            window_background: WindowBackgroundAppearance::Opaque,
            ..Default::default()
        };

        if let Err(problem) = cx.open_window(options, |window, cx| {
            window.set_window_title("Discodex HUD");
            window.on_window_should_close(cx, |_, cx| {
                cx.quit();
                true
            });
            cx.new(|cx| HudView::new(window, cx, monitor, peek))
        }) {
            *result
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(problem.to_string());
            cx.quit();
            return;
        }

        configure_hud_window(
            &monitor,
            HUD_WINDOW_W,
            initial_h,
            0.0,
            initial_click_through,
        );
    });

    if let Some(error) = error
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take()
    {
        return Err(io::Error::other(error).into());
    }
    Ok(())
}

struct HudView {
    focus_handle: FocusHandle,
    assets: Assets,
    monitor: HudMonitor,
    config_path: Option<PathBuf>,
    config_stamp: Option<usage_cache::CacheStamp>,
    live_path: Option<PathBuf>,
    live_stamp: Option<usage_cache::CacheStamp>,
    last_live_snap: Option<LiveAgentSnapshot>,
    usage_cache_path: Option<PathBuf>,
    usage_scope_key: Option<String>,
    usage_stamp: Option<(usage_cache::CacheStamp, String)>,
    cached_usage_cost: Option<f64>,
    cached_usage_recent: Vec<HudRecentItem>,
    hud_settings: HudSettings,
    theme: &'static Theme,
    pet: Option<Arc<RenderImage>>,
    pet_frame: usize,
    peek_event: Option<HudPeekEvent>,
    dwell: EdgeDwellTracker,
    dwell_progress: f32,
    resting_in_zone: bool,
    suppression: HudSuppressionFilter,
    last_suppressed_check: Instant,
    last_resting_pulse: Instant,
    rows: Vec<HudAgentRow>,
    recent_history: Vec<HudRecentItem>,
    today_cost_usd: Option<f64>,
    mode: HudMode,
    peek_mode: bool,
    show_recent_done: bool,
    peek_hovered: bool,
    peek_started_at: Instant,
    fullscreen_hidden: bool,
    expanded_steps: BTreeSet<String>,
    opened_at: Instant,
    unfurled_at: Instant,
    last_frame: Instant,
    last_refresh: Instant,
    last_config_refresh: Instant,
    left_hover_at: Option<Instant>,
    last_window_h: f32,
    last_click_through: bool,
    was_outside_mouse_down: bool,
    slide_y: SpringState,
    island_w: SpringState,
    island_h: SpringState,
    lip_w: SpringState,
}

impl HudView {
    fn new(_window: &mut Window, cx: &mut Context<Self>, monitor: HudMonitor, peek: bool) -> Self {
        let config_path = AppConfig::path().ok();
        let config_stamp = config_path
            .as_deref()
            .and_then(usage_cache::cache_file_stamp);
        let config = config_path
            .as_deref()
            .and_then(|path| AppConfig::load(path).ok())
            .unwrap_or_default();
        let theme = config.theme();
        let hud_settings = config.hud;
        let (usage_cache_path, usage_scope_key) = config_path
            .as_deref()
            .map(|cfg| {
                let (rates_path, cache_path) = usage_cache::paths_from_config(cfg);
                let scope_key =
                    crate::usage::usage_scope_key(&crate::provider::session_sources(), &rates_path);
                (Some(cache_path), Some(scope_key))
            })
            .unwrap_or((None, None));
        let live_path = live_agents::resolve_default_live_path().ok();
        let live_stamp = live_path.as_deref().and_then(usage_cache::cache_file_stamp);
        let now_ms = crate::now_ms();
        let last_live_snap = live_path
            .as_deref()
            .and_then(|path| live_agents::try_load_live_snapshot_checked(path).ok());
        let rows = last_live_snap
            .as_ref()
            .map(|snap| build_hud_rows(snap, now_ms, peek))
            .unwrap_or_default();
        let today = usage_cache::current_local_date();
        let (cached_usage_cost, cached_usage_recent, usage_stamp) =
            match (usage_cache_path.as_deref(), usage_scope_key.as_deref()) {
                (Some(cache_path), Some(scope_key)) => {
                    let (loaded, stamp) = usage_cache::load_cache_with_stamp(cache_path, scope_key);
                    let (cost, recent) = loaded
                        .map(|cached| extract_usage_cost_and_recent(cached, &today))
                        .unwrap_or((None, Vec::new()));
                    (cost, recent, stamp.map(|s| (s, today)))
                }
                _ => (None, Vec::new(), None),
            };
        let recent_history = merge_recent_history(last_live_snap.as_ref(), &cached_usage_recent);
        let today_cost_usd = cached_usage_cost;

        let compact_w = estimate_compact_width(&rows, today_cost_usd);
        let mut slide_y = SpringState::default();
        slide_y.snap_to(HUD_TOP_HIDDEN_Y);
        if peek {
            slide_y.set_target(HUD_TOP_REST_Y);
        }

        let mut island_w = SpringState::default();
        island_w.snap_to(compact_w);

        let mut island_h = SpringState::default();
        island_h.snap_to(HUD_COMPACT_H);

        let mut lip_w = SpringState::default();
        lip_w.snap_to(HUD_BAR_W);

        let now = Instant::now();
        let initial_suppressed = is_hud_suppressed();
        if peek && hud_settings.sound && !initial_suppressed {
            let primary_kind = rows.first().map(|r| r.kind).unwrap_or(HudKind::Done);
            play_hud_chime(primary_kind);
        }
        let mut view = Self {
            focus_handle: cx.focus_handle(),
            assets: Assets::load(),
            monitor,
            config_path,
            config_stamp,
            live_path,
            live_stamp,
            last_live_snap,
            usage_cache_path,
            usage_scope_key,
            usage_stamp,
            cached_usage_cost,
            cached_usage_recent,
            theme,
            pet: hud_settings.resolved_pet(theme).load(),
            pet_frame: 0,
            hud_settings,
            peek_event: HudPeekEvent::open_or_create(),
            dwell: EdgeDwellTracker::new(),
            dwell_progress: 0.0,
            resting_in_zone: false,
            suppression: HudSuppressionFilter::default(),
            last_suppressed_check: now,
            last_resting_pulse: now,
            rows,
            recent_history,
            today_cost_usd,
            mode: if peek {
                HudMode::Compact
            } else {
                HudMode::Resting
            },
            peek_mode: peek,
            show_recent_done: peek,
            peek_hovered: false,
            peek_started_at: now,
            fullscreen_hidden: false,
            expanded_steps: BTreeSet::new(),
            opened_at: now,
            unfurled_at: now,
            last_frame: now,
            last_refresh: now,
            last_config_refresh: now,
            left_hover_at: None,
            last_window_h: if peek {
                HUD_COMPACT_WIN_H
            } else {
                HUD_RESTING_WIN_H
            },
            last_click_through: !peek,
            was_outside_mouse_down: false,
            slide_y,
            island_w,
            island_h,
            lip_w,
        };

        view.pet_frame = view.current_pet_frame();
        cx.spawn(async move |this, cx| {
            loop {
                let interval = this
                    .read_with(cx, |view, _| match view.mode {
                        HudMode::Resting => {
                            if view.resting_in_zone || view.dwell_progress > 0.001 {
                                25
                            } else {
                                HUD_RESTING_TICK_MS
                            }
                        }
                        HudMode::Compact | HudMode::Expanded | HudMode::Tucking => 40,
                    })
                    .unwrap_or(HUD_RESTING_TICK_MS);
                Timer::after(Duration::from_millis(interval)).await;
                let keep_going = this
                    .update(cx, |view, cx| view.on_tick(cx))
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();

        view
    }

    fn refresh_config_if_changed(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.config_path.as_deref() else {
            return;
        };
        let stamp = usage_cache::cache_file_stamp(path);
        if stamp == self.config_stamp {
            return;
        }
        if let Ok(cfg) = AppConfig::load(path) {
            self.config_stamp = stamp;
            let theme = cfg.theme();
            let next_pet = cfg.hud.resolved_pet(theme);
            if self.hud_settings.resolved_pet(self.theme).id != next_pet.id {
                if let Some(previous) = self.pet.take() {
                    cx.drop_image(previous, None);
                }
                self.pet = next_pet.load();
            }
            self.theme = theme;
            self.hud_settings = cfg.hud;
            cx.notify();
        }
    }

    fn refresh_usage_if_changed(&mut self) -> bool {
        let (Some(cache_path), Some(scope_key)) = (
            self.usage_cache_path.as_deref(),
            self.usage_scope_key.as_deref(),
        ) else {
            return false;
        };
        let Some(stamp) = usage_cache::cache_file_stamp(cache_path) else {
            return false;
        };
        let today = usage_cache::current_local_date();
        if self
            .usage_stamp
            .as_ref()
            .is_some_and(|(prev_stamp, prev_date)| *prev_stamp == stamp && *prev_date == today)
        {
            return false;
        }
        let (loaded, stable_stamp) = usage_cache::load_cache_with_stamp(cache_path, scope_key);
        if let Some(cached) = loaded {
            let (cost, recent) = extract_usage_cost_and_recent(cached, &today);
            self.cached_usage_cost = cost;
            self.today_cost_usd = cost;
            self.cached_usage_recent = recent;
            if let Some(stable) = stable_stamp {
                self.usage_stamp = Some((stable, today));
            }
            return true;
        }
        false
    }

    fn reload_live(
        &mut self,
        force_usage: bool,
        force_rebuild: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut live_changed = false;
        if let Some(path) = self.live_path.as_deref() {
            let stamp = usage_cache::cache_file_stamp(path);
            if stamp != self.live_stamp
                && let Ok(snap) = live_agents::try_load_live_snapshot_checked(path)
            {
                self.live_stamp = stamp;
                self.last_live_snap = Some(snap);
                live_changed = true;
            }
        }
        let usage_changed = if force_usage {
            self.refresh_usage_if_changed()
        } else {
            false
        };
        let needs_elapsed_tick = self.mode != HudMode::Resting && !self.rows.is_empty();
        if live_changed || force_rebuild || needs_elapsed_tick {
            let now_ms = crate::now_ms();
            if let Some(snap) = self.last_live_snap.as_ref() {
                self.rows = build_hud_rows(snap, now_ms, self.show_recent_done);
            }
        }
        if live_changed || usage_changed || force_rebuild {
            self.recent_history =
                merge_recent_history(self.last_live_snap.as_ref(), &self.cached_usage_recent);
            let valid_ids: BTreeSet<&str> = self.rows.iter().map(|r| r.id.as_str()).collect();
            self.expanded_steps
                .retain(|id| valid_ids.contains(id.as_str()));
            self.sync_targets(cx);
        }
        live_changed || usage_changed || needs_elapsed_tick
    }

    fn compact_target_width(&self) -> f32 {
        estimate_compact_width(&self.rows, self.today_cost_usd)
    }

    fn expanded_target_height(&self) -> f32 {
        if self.rows.is_empty() && !self.recent_history.is_empty() {
            let count = self.recent_history.len().min(3) as f32;
            let header_h = 54.0;
            let list_pad = 8.0;
            let row_h = 51.0;
            let gaps = (count - 1.0).max(0.0) * 2.0;
            let footer_h = 35.0;
            return (header_h + list_pad + count * row_h + gaps + footer_h)
                .clamp(146.0, HUD_MAX_EXPANDED_H);
        }
        estimate_expanded_height(&self.rows, &self.expanded_steps)
    }

    fn sync_targets(&mut self, cx: &mut Context<Self>) {
        match self.mode {
            HudMode::Resting => {
                self.slide_y.set_target(HUD_TOP_HIDDEN_Y);
                self.island_w.set_target(self.compact_target_width());
                self.island_h.set_target(HUD_COMPACT_H);
                self.ensure_window_state(HUD_RESTING_WIN_H, true, cx);
            }
            HudMode::Compact => {
                self.slide_y.set_target(HUD_TOP_REST_Y);
                self.island_w.set_target(self.compact_target_width());
                self.island_h.set_target(HUD_COMPACT_H);
                self.ensure_window_state(HUD_COMPACT_WIN_H, false, cx);
            }
            HudMode::Expanded => {
                let target_h = self.expanded_target_height();
                self.slide_y.set_target(HUD_TOP_REST_Y);
                self.island_w.set_target(HUD_EXPANDED_W);
                self.island_h.set_target(target_h);
                self.ensure_window_state((target_h + 26.0).max(HUD_COMPACT_WIN_H), false, cx);
            }
            HudMode::Tucking => {
                self.slide_y.set_target(HUD_TOP_HIDDEN_Y);
            }
        }
    }

    /// Defers Win32 `SetWindowPos` onto GPUI's foreground executor so `WM_SIZE` never
    /// re-enters `Window::bounds_changed` while `App` is borrowed by an event or timer handler.
    fn ensure_window_state(&mut self, desired_h: f32, click_through: bool, cx: &mut Context<Self>) {
        if (self.last_window_h - desired_h).abs() >= 1.5 || self.last_click_through != click_through
        {
            self.last_window_h = desired_h;
            self.last_click_through = click_through;
            let monitor = self.monitor;
            cx.foreground_executor()
                .spawn(async move {
                    position_hud_window(&monitor, HUD_WINDOW_W, desired_h, 0.0, click_through);
                })
                .detach();
        }
    }

    fn unfurl(&mut self, peek: bool, cx: &mut Context<Self>) {
        let now = Instant::now();
        self.mode = HudMode::Compact;
        self.peek_mode = peek;
        self.show_recent_done = peek;
        self.peek_hovered = false;
        self.peek_started_at = now;
        self.unfurled_at = now;
        self.last_frame = now;
        self.left_hover_at = None;
        self.dwell_progress = 0.0;
        self.resting_in_zone = false;
        self.reload_live(true, true, cx);
        self.pet_frame = self.current_pet_frame();
        if peek && self.hud_settings.sound {
            let primary_kind = self.rows.first().map(|r| r.kind).unwrap_or(HudKind::Done);
            play_hud_chime(primary_kind);
        }
        self.slide_y.snap_to(HUD_TOP_HIDDEN_Y);
        self.slide_y.set_target(HUD_TOP_REST_Y);
        self.island_w.snap_to(self.compact_target_width());
        self.island_h.snap_to(HUD_COMPACT_H);
        self.sync_targets(cx);
        cx.notify();
    }

    fn expand(&mut self, cx: &mut Context<Self>) {
        if self.mode == HudMode::Tucking || self.mode == HudMode::Resting {
            return;
        }
        self.mode = HudMode::Expanded;
        self.peek_mode = false;
        self.left_hover_at = None;
        self.last_frame = Instant::now();
        self.sync_targets(cx);
        cx.notify();
    }

    fn collapse(&mut self, cx: &mut Context<Self>) {
        if self.mode != HudMode::Expanded {
            return;
        }
        self.mode = HudMode::Compact;
        self.left_hover_at = None;
        self.last_frame = Instant::now();
        self.sync_targets(cx);
        cx.notify();
    }

    fn begin_tuck(&mut self, cx: &mut Context<Self>) {
        if self.mode == HudMode::Tucking || self.mode == HudMode::Resting {
            return;
        }
        self.mode = HudMode::Tucking;
        self.expanded_steps.clear();
        self.last_frame = Instant::now();
        self.slide_y.set_target(HUD_TOP_HIDDEN_Y);
        cx.notify();
    }

    fn finish_tuck(&mut self, cx: &mut Context<Self>) {
        self.mode = HudMode::Resting;
        self.peek_mode = false;
        self.show_recent_done = false;
        // Completed rows belong to the peek only. A snapshot may not change again.
        self.rows.retain(|row| row.kind != HudKind::Done);
        self.dwell_progress = 0.0;
        self.lip_w.snap_to(HUD_BAR_W);
        // Disarm dwell tracker until cursor leaves top edge so it won't bounce back open.
        self.dwell.tick(
            false,
            false,
            true,
            crate::now_ms(),
            self.hud_settings.hover_delay_ms,
        );
        self.sync_targets(cx);
    }

    fn toggle_steps(&mut self, id: String, cx: &mut Context<Self>) {
        if !self.expanded_steps.remove(&id) {
            self.expanded_steps.insert(id);
        }
        self.last_frame = Instant::now();
        self.sync_targets(cx);
        cx.notify();
    }

    fn on_tick(&mut self, cx: &mut Context<Self>) -> bool {
        let now = Instant::now();

        let mut data_changed = false;
        if now.duration_since(self.last_config_refresh)
            >= Duration::from_millis(HUD_CONFIG_REFRESH_MS)
        {
            self.last_config_refresh = now;
            self.refresh_config_if_changed(cx);
            if self.refresh_usage_if_changed() {
                self.recent_history =
                    merge_recent_history(self.last_live_snap.as_ref(), &self.cached_usage_recent);
                self.sync_targets(cx);
                data_changed = true;
            }
            if !self.hud_settings.enabled {
                cx.quit();
                return false;
            }
        }

        if now.duration_since(self.last_refresh) >= Duration::from_millis(HUD_REFRESH_INTERVAL_MS) {
            self.last_refresh = now;
            let check_usage = self.mode != HudMode::Resting;
            if self.reload_live(check_usage, false, cx) {
                data_changed = true;
            }
        }

        // Advance from wall time, so delayed ticks never build up a queue of frames.
        if self.pet.is_some() && matches!(self.mode, HudMode::Compact | HudMode::Expanded) {
            let frame = self.current_pet_frame();
            if frame != self.pet_frame {
                self.pet_frame = frame;
                data_changed = true;
            }
        }

        // Check for external auto-peek trigger from the tray worker.
        if self
            .peek_event
            .as_ref()
            .is_some_and(HudPeekEvent::poll_signaled)
            && self.hud_settings.auto_peek
            && !is_hud_suppressed()
        {
            match self.mode {
                HudMode::Resting | HudMode::Tucking => {
                    self.unfurl(true, cx);
                    return true;
                }
                HudMode::Compact => {
                    self.show_recent_done = true;
                    self.peek_started_at = now;
                    self.reload_live(true, true, cx);
                    if self.hud_settings.sound {
                        let primary_kind =
                            self.rows.first().map(|r| r.kind).unwrap_or(HudKind::Done);
                        play_hud_chime(primary_kind);
                    }
                    cx.notify();
                    return true;
                }
                HudMode::Expanded => {
                    self.reload_live(true, true, cx);
                    if self.hud_settings.sound {
                        let primary_kind =
                            self.rows.first().map(|r| r.kind).unwrap_or(HudKind::Done);
                        play_hud_chime(primary_kind);
                    }
                    cx.notify();
                    return true;
                }
            }
        }

        // Hide the resting bezel bar automatically during fullscreen games/videos or window drags.
        if self.mode == HudMode::Resting {
            let (cursor_mon, in_zone) = cursor_bezel_state()
                .map(|(monitor, x, y)| {
                    let in_zone = over_resting_hud(&monitor, x, y, self.lip_w.value);
                    (monitor, in_zone)
                })
                .unwrap_or((self.monitor, false));
            self.resting_in_zone = in_zone;
            let now_ms = crate::now_ms();
            if in_zone
                || self.suppression.is_pending_or_hidden()
                || now.duration_since(self.last_suppressed_check)
                    >= Duration::from_millis(HUD_SUPPRESS_POLL_MS)
            {
                self.last_suppressed_check = now;
                self.suppression.update(hud_suppression_signal(), now_ms);
            }
            let suppressed = self.suppression.hidden;
            if suppressed != self.fullscreen_hidden {
                self.fullscreen_hidden = suppressed;
                let visible = !suppressed;
                cx.foreground_executor()
                    .spawn(async move {
                        set_hud_visible(visible);
                    })
                    .detach();
            }

            if in_zone && !suppressed && cursor_mon.left != self.monitor.left {
                self.monitor = cursor_mon;
                let monitor = self.monitor;
                cx.foreground_executor()
                    .spawn(async move {
                        position_hud_window(&monitor, HUD_WINDOW_W, HUD_RESTING_WIN_H, 0.0, true);
                    })
                    .detach();
            }

            let dwell_suppressed = suppressed || (in_zone && is_any_mouse_button_down());
            let triggered = self.dwell.tick(
                in_zone,
                dwell_suppressed,
                false,
                now_ms,
                self.hud_settings.hover_delay_ms,
            );
            let prev_dwell = self.dwell_progress;
            self.dwell_progress = self
                .dwell
                .progress(now_ms, self.hud_settings.hover_delay_ms);
            let target_lip = HUD_BAR_W + self.dwell_progress * (HUD_BAR_HOVER_W - HUD_BAR_W);
            let lip_target_changed = (self.lip_w.target - target_lip).abs() > 0.2;
            if lip_target_changed {
                self.last_frame = now;
                self.lip_w.set_target(target_lip);
            }

            if triggered {
                self.unfurl(false, cx);
                return true;
            }
            let pulse_due = !suppressed
                && self
                    .rows
                    .first()
                    .is_some_and(|row| row.kind == HudKind::Input)
                && now.duration_since(self.last_resting_pulse)
                    >= Duration::from_millis(HUD_RESTING_PULSE_MS);
            if data_changed
                || lip_target_changed
                || (self.dwell_progress - prev_dwell).abs() > 0.001
                || pulse_due
            {
                if pulse_due {
                    self.last_resting_pulse = now;
                }
                cx.notify();
            }
            return true;
        }
        self.resting_in_zone = false;

        self.suppression.reset();
        if self.fullscreen_hidden {
            self.fullscreen_hidden = false;
            cx.foreground_executor()
                .spawn(async move {
                    set_hud_visible(true);
                })
                .detach();
        }

        if self.mode == HudMode::Tucking {
            if self.slide_y.value <= HUD_TOP_HIDDEN_Y + 1.5 {
                self.finish_tuck(cx);
                cx.notify();
            }
            return true;
        }

        let near = is_cursor_near_island(
            &self.monitor,
            self.island_w.value,
            self.slide_y.value.max(0.0),
            self.island_h.value,
            18.0,
        );
        match self.mode {
            HudMode::Compact => {
                if self.peek_mode {
                    if near {
                        self.peek_hovered = true;
                        self.left_hover_at = None;
                    } else if self.peek_hovered {
                        let since = *self.left_hover_at.get_or_insert(now);
                        if now.duration_since(since) >= Duration::from_millis(HUD_LEAVE_GRACE_MS) {
                            self.begin_tuck(cx);
                            return true;
                        }
                    } else if now.duration_since(self.peek_started_at)
                        >= Duration::from_millis(HUD_AUTO_PEEK_MS)
                    {
                        self.begin_tuck(cx);
                        return true;
                    }
                } else if near {
                    self.left_hover_at = None;
                } else {
                    let since = *self.left_hover_at.get_or_insert(now);
                    if now.duration_since(since) >= Duration::from_millis(HUD_LEAVE_GRACE_MS) {
                        self.begin_tuck(cx);
                        return true;
                    }
                }
            }
            HudMode::Expanded => {
                let mouse_down = is_primary_mouse_down();
                let outside = !is_cursor_near_island(
                    &self.monitor,
                    self.island_w.value,
                    self.slide_y.value.max(0.0),
                    self.island_h.value,
                    4.0,
                );
                if mouse_down && outside && !self.was_outside_mouse_down {
                    self.begin_tuck(cx);
                    return true;
                }
                self.was_outside_mouse_down = mouse_down && outside;
            }
            HudMode::Resting | HudMode::Tucking => {}
        }

        if data_changed {
            cx.notify();
        }
        true
    }

    fn current_pet_frame(&self) -> usize {
        let kind = self
            .rows
            .first()
            .map(|row| row.kind)
            .unwrap_or(HudKind::Idle);
        let animation = match kind {
            HudKind::Plan => Animation::Thinking,
            HudKind::Run => Animation::Running,
            HudKind::Waiting => Animation::Waiting,
            HudKind::Input => Animation::Input,
            HudKind::Done => Animation::Done,
            HudKind::Idle => {
                let now = crate::now_ms();
                let just_finished = self.last_live_snap.as_ref().is_some_and(|snap| {
                    snap.recent_completed.iter().any(|entry| {
                        (0..HUD_AUTO_PEEK_MS as i64)
                            .contains(&now.saturating_sub(entry.completed_at_ms))
                    })
                });
                if just_finished {
                    Animation::Done
                } else {
                    Animation::Idle
                }
            }
        };
        animation.frame(self.opened_at.elapsed().as_millis() as u64)
    }

    fn render_pet(&self, height: f32) -> Option<AnyElement> {
        let image = self.pet.clone()?;
        let frame = self.pet_frame;
        Some(
            canvas(
                |bounds, _, _| bounds,
                move |_, bounds, window, _| {
                    let _ = window.paint_image(bounds, Default::default(), image, frame, false);
                },
            )
            .w(px(height * 60.0 / 68.0))
            .h(px(height))
            .flex_shrink_0()
            .into_any_element(),
        )
    }

    fn render_resting_bar(&self, t_secs: f32) -> impl IntoElement {
        let dwell = self.dwell_progress;
        let width = self.lip_w.value.clamp(HUD_BAR_W, HUD_BAR_HOVER_W);
        let kinds = self
            .rows
            .iter()
            .take(HUD_MAX_VISIBLE_AGENTS)
            .map(|row| row.kind)
            .chain(self.rows.is_empty().then_some(HudKind::Idle));
        let segments = kinds.map(|kind| {
            // Only a request for input pulses. Background work stays steady.
            let alpha = match kind {
                HudKind::Input => 211.0 + 43.0 * (t_secs * 2.8).sin(),
                HudKind::Waiting => 175.0,
                HudKind::Idle => 128.0,
                _ => 218.0,
            };
            let alpha = (alpha + dwell * (255.0 - alpha)).round() as u8;
            div()
                .flex_1()
                .h_full()
                .rounded_full()
                .bg(rgba(with_alpha(kind.accent(), alpha)))
        });

        // A one-pixel dark rim keeps the colors legible over light title bars.
        div().w_full().flex().items_start().justify_center().child(
            div()
                .mt(px(HUD_BAR_TOP))
                .w(px(width))
                .h(px(HUD_BAR_H))
                .rounded_full()
                .bg(rgba(with_alpha(HUD_BG, 220)))
                .p(px(1.))
                .flex()
                .gap(px(2.))
                .children(segments),
        )
    }

    fn render_compact_contents(&self, t_secs: f32) -> impl IntoElement {
        let theme = self.theme;
        let content_alpha =
            ((self.unfurled_at.elapsed().as_secs_f32() - 0.02) / 0.11).clamp(0.0, 1.0);
        if let Some(primary) = self.rows.first() {
            let step_chip =
                StepSummary::from_steps(&primary.steps).map(|s| format!("{}/{}", s.done, s.total));
            let secondary_dots: Vec<u32> = self
                .rows
                .iter()
                .skip(1)
                .take(4)
                .map(|r| r.kind.accent())
                .collect();

            div()
                .size_full()
                .opacity(content_alpha)
                .px(px(13.))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(10.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(self.render_pet(32.).unwrap_or_else(|| {
                            render_state_indicator(primary.kind, t_secs).into_any_element()
                        }))
                        .child(
                            div()
                                .pb(px(1.))
                                .text_size(px(13.))
                                .line_height(px(16.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(HUD_TEXT_PRIMARY))
                                .truncate()
                                .child(primary.project.clone()),
                        )
                        .child(
                            div()
                                .pb(px(1.))
                                .flex_shrink_0()
                                .text_size(px(12.5))
                                .line_height(px(16.))
                                .text_color(rgb(if primary.kind == HudKind::Input {
                                    COLOR_INPUT_TEXT
                                } else {
                                    HUD_TEXT_SECONDARY
                                }))
                                .child(primary.kind.status_label()),
                        )
                        .when_some(step_chip, |d, chip| {
                            d.child(
                                div()
                                    .flex_shrink_0()
                                    .px(px(6.5))
                                    .py(px(1.5))
                                    .rounded(px(99.))
                                    .bg(rgb(theme.tint(HUD_PILL_BG, 13)))
                                    .text_size(px(11.))
                                    .line_height(px(13.))
                                    .text_color(rgb(theme.accent))
                                    .child(chip),
                            )
                        }),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(7.))
                        .child(
                            div()
                                .pb(px(1.))
                                .text_size(px(12.5))
                                .line_height(px(16.))
                                .text_color(rgb(theme.accent))
                                .child(format_duration_short(primary.elapsed_ms)),
                        )
                        .when(!secondary_dots.is_empty(), |d| {
                            d.child(
                                div()
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .children(secondary_dots.into_iter().map(|color| {
                                        div().size(px(6.)).rounded(px(99.)).bg(rgb(color))
                                    })),
                            )
                        }),
                )
                .into_any_element()
        } else {
            let spend = self
                .today_cost_usd
                .filter(|c| *c > 0.0)
                .map(|c| format!("${c:.2}"));
            div()
                .size_full()
                .opacity(content_alpha)
                .px(px(14.))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(10.))
                .child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(self.render_pet(32.).unwrap_or_else(|| {
                            img(self.assets.hud_brand_icon())
                                .size(px(18.))
                                .flex_shrink_0()
                                .rounded(px(5.))
                                .object_fit(ObjectFit::Contain)
                                .into_any_element()
                        }))
                        .child(
                            div()
                                .pb(px(1.))
                                .flex_shrink_0()
                                .text_size(px(13.))
                                .line_height(px(16.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(HUD_TEXT_PRIMARY))
                                .child("All quiet"),
                        ),
                )
                .when_some(spend, |d, label| {
                    d.child(
                        div()
                            .pb(px(1.))
                            .flex_shrink_0()
                            .text_size(px(12.5))
                            .line_height(px(16.))
                            .text_color(rgb(HUD_TEXT_SECONDARY))
                            .child(label),
                    )
                })
                .into_any_element()
        }
    }

    fn render_expanded_contents(&self, t_secs: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let working_count = self
            .rows
            .iter()
            .filter(|r| {
                r.kind != HudKind::Done && r.kind != HudKind::Idle && r.kind != HudKind::Waiting
            })
            .count();
        let passive_waiting_count = self
            .rows
            .iter()
            .filter(|r| r.kind == HudKind::Waiting)
            .count();
        let waiting_count = self
            .rows
            .iter()
            .filter(|r| r.kind == HudKind::Input)
            .count();
        let header_title = if working_count == 1 {
            "1 agent working".to_string()
        } else if working_count > 1 {
            format!("{working_count} agents working")
        } else if passive_waiting_count == 1 {
            "1 agent waiting".to_string()
        } else if passive_waiting_count > 1 {
            format!("{passive_waiting_count} agents waiting")
        } else if !self.rows.is_empty() {
            "Recently finished".to_string()
        } else if !self.recent_history.is_empty() {
            "Recent history".to_string()
        } else {
            "No active agents".to_string()
        };

        let header_sub: Option<(String, u32)> = if waiting_count > 0 {
            Some((format!("{waiting_count} waiting on you"), COLOR_INPUT_TEXT))
        } else if working_count > 0 && passive_waiting_count > 0 {
            Some((format!("{passive_waiting_count} waiting"), COLOR_WAITING))
        } else if self.rows.is_empty() && !self.recent_history.is_empty() {
            Some(("No active runs".to_string(), HUD_TEXT_MUTED))
        } else {
            None
        };

        let header = div()
            .w_full()
            .flex_shrink_0()
            .pl(px(16.))
            .pr(px(14.))
            .pt(px(if self.pet.is_some() { 5. } else { 10. }))
            .pb(px(if self.pet.is_some() { 5. } else { 9. }))
            .border_b_1()
            .border_color(rgba(HUD_DIVIDER))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.))
            .children(self.render_pet(35.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .child(
                        div()
                            .text_size(px(14.))
                            .line_height(px(18.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(HUD_TEXT_PRIMARY))
                            .truncate()
                            .child(header_title),
                    )
                    .when_some(header_sub, |d, (sub_text, sub_color)| {
                        d.child(
                            div()
                                .text_size(px(12.))
                                .line_height(px(15.))
                                .font_weight(if sub_color == HUD_TEXT_MUTED {
                                    FontWeight::NORMAL
                                } else {
                                    FontWeight::MEDIUM
                                })
                                .text_color(rgb(sub_color))
                                .truncate()
                                .child(sub_text),
                        )
                    }),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .id("hud-open-discodex")
                            .h(px(26.))
                            .px(px(12.))
                            .rounded_full()
                            .bg(rgb(theme.tint(HUD_PILL_BG, 16)))
                            .flex()
                            .items_center()
                            .justify_center()
                            .hover(move |s| s.bg(rgb(theme.tint(HUD_PILL_HOVER, 21))))
                            .cursor_pointer()
                            .pb(px(1.))
                            .text_size(px(12.))
                            .line_height(px(14.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(theme.accent))
                            .child("Open")
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|view, _, _, cx| {
                                    cx.stop_propagation();
                                    let _ = show_workbench();
                                    view.begin_tuck(cx);
                                }),
                            ),
                    )
                    .child(
                        div()
                            .id("hud-collapse")
                            .size(px(26.))
                            .rounded_full()
                            .bg(rgb(HUD_PILL_BG))
                            .flex()
                            .items_center()
                            .justify_center()
                            .hover(|s| s.bg(rgb(HUD_PILL_HOVER)).text_color(rgb(HUD_TEXT_PRIMARY)))
                            .cursor_pointer()
                            .font_family(FONT_ICON)
                            .text_size(px(9.5))
                            .text_color(rgb(HUD_TEXT_SECONDARY))
                            .child("\u{E70E}")
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|view, _, _, cx| {
                                    cx.stop_propagation();
                                    view.collapse(cx);
                                }),
                            ),
                    ),
            );

        let mut pinned_footer = None;
        let body = if self.rows.is_empty() && !self.recent_history.is_empty() {
            let now_ms = crate::now_ms();
            let mut hist_col = div()
                .w_full()
                .flex_shrink_0()
                .px(px(6.))
                .py(px(4.))
                .flex()
                .flex_col()
                .gap(px(2.));
            for (idx, item) in self.recent_history.iter().take(3).enumerate() {
                let icon = self.assets.hud_provider_icon(&item.provider_slug);
                let fallback_letter = item
                    .provider_name
                    .chars()
                    .next()
                    .unwrap_or('?')
                    .to_uppercase()
                    .to_string();
                let focus_slug = item.provider_slug.clone();
                let focus_project = item.project.clone();
                let rel = format_relative_time(item.last_seen_ms, now_ms);
                let meta_line = if item.subline.is_empty() {
                    item.provider_name.clone()
                } else {
                    format!("{} · {}", item.provider_name, item.subline)
                };

                hist_col = hist_col.child(
                    div()
                        .id(("hud-recent-row", idx))
                        .w_full()
                        .px(px(10.))
                        .py(px(8.))
                        .rounded(px(14.))
                        .hover(move |s| s.bg(rgba(with_alpha(theme.accent, 16))))
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |view, _, _, cx| {
                                cx.stop_propagation();
                                let slug = focus_slug.clone();
                                let project = focus_project.clone();
                                cx.foreground_executor()
                                    .spawn(async move {
                                        if !crate::foreground::focus_provider_window(
                                            &slug, &project,
                                        ) {
                                            let _ = show_workbench();
                                        }
                                    })
                                    .detach();
                                view.begin_tuck(cx);
                            }),
                        )
                        .flex()
                        .items_start()
                        .gap(px(11.))
                        .child(match icon {
                            Some(src) => img(src)
                                .size(px(34.))
                                .flex_shrink_0()
                                .rounded(px(9.))
                                .object_fit(ObjectFit::Contain)
                                .into_any_element(),
                            None => div()
                                .size(px(34.))
                                .flex_shrink_0()
                                .rounded(px(9.))
                                .bg(rgb(HUD_PILL_BG))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(13.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(HUD_TEXT_PRIMARY))
                                .child(fallback_letter)
                                .into_any_element(),
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(1.5))
                                .child(
                                    div()
                                        .text_size(px(13.5))
                                        .line_height(px(17.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(rgb(HUD_TEXT_PRIMARY))
                                        .truncate()
                                        .child(item.project.clone()),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .line_height(px(16.))
                                        .text_color(rgb(HUD_TEXT_SECONDARY))
                                        .truncate()
                                        .child(meta_line),
                                ),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .pt(px(1.))
                                .text_size(px(12.))
                                .text_color(rgb(HUD_TEXT_MUTED))
                                .child(rel),
                        ),
                );
            }

            let spend_text = self
                .today_cost_usd
                .filter(|c| *c > 0.0)
                .map(|c| format!("Today's spend ${c:.2}"))
                .unwrap_or_else(|| "Watching 23 local harnesses".to_string());
            pinned_footer = Some(
                div()
                    .w_full()
                    .flex_shrink_0()
                    .px(px(16.))
                    .py(px(9.))
                    .border_t_1()
                    .border_color(rgba(HUD_DIVIDER))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .text_color(rgb(HUD_TEXT_MUTED))
                            .child(spend_text),
                    )
                    .child(
                        div()
                            .id("hud-recent-open")
                            .cursor_pointer()
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(HUD_TEXT_SECONDARY))
                            .hover(|s| s.text_color(rgb(HUD_TEXT_PRIMARY)))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|view, _, _, cx| {
                                    cx.stop_propagation();
                                    let _ = show_workbench();
                                    view.begin_tuck(cx);
                                }),
                            )
                            .child("Open Discodex"),
                    )
                    .into_any_element(),
            );

            hist_col.into_any_element()
        } else if self.rows.is_empty() {
            let spend = self
                .today_cost_usd
                .filter(|c| *c > 0.0)
                .map(|c| format!("Today's spend · ${c:.2} across 23 harnesses"))
                .unwrap_or_else(|| "Watching all 23 local AI harnesses".to_string());
            div()
                .w_full()
                .flex_shrink_0()
                .px(px(18.))
                .py(px(14.))
                .flex()
                .flex_col()
                .items_center()
                .child(
                    img(self.assets.hud_brand_icon())
                        .size(px(34.))
                        .rounded(px(9.))
                        .object_fit(ObjectFit::Contain),
                )
                .child(
                    div()
                        .mt(px(10.))
                        .text_size(px(14.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(HUD_TEXT_PRIMARY))
                        .child("All quiet"),
                )
                .child(
                    div()
                        .mt(px(3.))
                        .text_size(px(12.))
                        .text_color(rgb(HUD_TEXT_SECONDARY))
                        .child(spend),
                )
                .child(
                    div()
                        .id("hud-idle-card")
                        .mt(px(13.))
                        .w_full()
                        .h(px(36.))
                        .rounded_full()
                        .bg(rgb(theme.accent))
                        .hover(move |s| s.bg(rgb(theme.tint(0xFFFFFF, 80))))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(HUD_BG))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|view, _, _, cx| {
                                cx.stop_propagation();
                                let _ = show_workbench();
                                view.begin_tuck(cx);
                            }),
                        )
                        .child("Open Discodex"),
                )
                .into_any_element()
        } else {
            let mut rows_col = div()
                .w_full()
                .flex_shrink_0()
                .px(px(6.))
                .py(px(4.))
                .flex()
                .flex_col()
                .gap(px(2.));
            for (idx, row) in self.rows.iter().take(HUD_MAX_VISIBLE_AGENTS).enumerate() {
                rows_col = rows_col.child(self.render_agent_row(idx, row, t_secs, cx));
            }
            rows_col.into_any_element()
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .child(
                div()
                    .id("hud-expanded-body")
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(body),
            )
            .when_some(pinned_footer, |d, footer| d.child(footer))
    }

    fn render_agent_row(
        &self,
        idx: usize,
        row: &HudAgentRow,
        t_secs: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let icon = self.assets.hud_provider_icon(&row.provider_slug);
        let fallback_letter = provider_display(&row.provider_slug)
            .chars()
            .next()
            .unwrap_or('?')
            .to_uppercase()
            .to_string();

        let step_summary = StepSummary::from_steps(&row.steps);
        let steps_open = self.expanded_steps.contains(&row.id);
        let row_id = row.id.clone();
        let focus_slug = row.provider_slug.clone();
        let focus_project = row.project.clone();

        let meta_line = match row.kind {
            HudKind::Input => {
                if row.subline.is_empty() {
                    format!("Needs input · {}", row.provider_name)
                } else {
                    format!("Needs input · {}", row.subline)
                }
            }
            HudKind::Done => row.subline.clone(),
            _ => {
                if row.subline.is_empty() {
                    format!("{} · {}", row.provider_name, row.kind.status_label())
                } else {
                    format!("{} · {}", row.provider_name, row.subline)
                }
            }
        };
        let meta_color = if row.kind == HudKind::Input {
            COLOR_INPUT_TEXT
        } else {
            HUD_TEXT_SECONDARY
        };

        let main_line = div()
            .id(("hud-agent-row", idx))
            .w_full()
            .px(px(10.))
            .py(px(8.))
            .rounded(px(14.))
            .hover(move |s| s.bg(rgba(with_alpha(theme.accent, 16))))
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, _, _, cx| {
                    cx.stop_propagation();
                    let slug = focus_slug.clone();
                    let project = focus_project.clone();
                    cx.foreground_executor()
                        .spawn(async move {
                            if !crate::foreground::focus_provider_window(&slug, &project) {
                                let _ = show_workbench();
                            }
                        })
                        .detach();
                    view.begin_tuck(cx);
                }),
            )
            .flex()
            .items_start()
            .gap(px(11.))
            .child(match icon {
                Some(src) => img(src)
                    .size(px(34.))
                    .flex_shrink_0()
                    .rounded(px(9.))
                    .object_fit(ObjectFit::Contain)
                    .into_any_element(),
                None => div()
                    .size(px(34.))
                    .flex_shrink_0()
                    .rounded(px(9.))
                    .bg(rgb(HUD_PILL_BG))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(HUD_TEXT_PRIMARY))
                    .child(fallback_letter)
                    .into_any_element(),
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(1.5))
                    .child(
                        div()
                            .text_size(px(13.5))
                            .line_height(px(17.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(HUD_TEXT_PRIMARY))
                            .truncate()
                            .child(row.project.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .text_color(rgb(meta_color))
                            .truncate()
                            .child(meta_line),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .pt(px(1.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(render_state_indicator(row.kind, t_secs))
                    .child(
                        div()
                            .pb(px(1.))
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .text_color(rgb(HUD_TEXT_MUTED))
                            .child(format_duration_short(row.elapsed_ms)),
                    ),
            );

        let steps_block = step_summary.map(|summary| {
            let ratio = if summary.total > 0 {
                summary.done as f32 / summary.total as f32
            } else {
                0.0
            };
            let chevron = if steps_open { "\u{E70E}" } else { "\u{E70D}" };
            let count_text = format!("{} of {} steps", summary.done, summary.total);

            let mut block = div()
                .pl(px(55.))
                .pr(px(10.))
                .pb(px(6.))
                .flex()
                .flex_col()
                .items_start()
                .gap(px(6.))
                .child(
                    div()
                        .id(("hud-steps-toggle", idx))
                        .flex()
                        .items_center()
                        .gap(px(7.))
                        .pl(px(9.))
                        .pr(px(11.))
                        .py(px(4.5))
                        .rounded_full()
                        .bg(rgb(HUD_PILL_BG))
                        .hover(|s| s.bg(rgb(HUD_PILL_HOVER)).text_color(rgb(HUD_TEXT_PRIMARY)))
                        .cursor_pointer()
                        .child(render_step_progress_ring(
                            ratio,
                            summary.done == summary.total,
                        ))
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(HUD_TEXT_SECONDARY))
                                .child(count_text),
                        )
                        .child(
                            div()
                                .font_family(FONT_ICON)
                                .text_size(px(9.))
                                .text_color(rgb(HUD_TEXT_MUTED))
                                .child(chevron),
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |view, _, _, cx| {
                                cx.stop_propagation();
                                view.toggle_steps(row_id.clone(), cx);
                            }),
                        ),
                );

            if steps_open {
                let mut list = div()
                    .w_full()
                    .px(px(11.))
                    .py(px(8.))
                    .rounded(px(12.))
                    .bg(rgb(theme.tint(HUD_STEPS_BG, 5)))
                    .flex()
                    .flex_col()
                    .gap(px(6.));

                for step in &row.steps {
                    list = list.child(render_step_item(step));
                }
                block = block.child(list);
            }

            block
        });

        div()
            .w_full()
            .flex()
            .flex_col()
            .child(main_line)
            .when_some(steps_block, |d, block| d.child(block))
    }
}

impl Render for HudView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        let dt = now
            .duration_since(self.last_frame)
            .as_secs_f32()
            .clamp(0.0, 0.05);
        self.last_frame = now;
        let t_secs = self.opened_at.elapsed().as_secs_f32();

        if self.mode == HudMode::Resting {
            let lip_moving = step_px(&mut self.lip_w, dt, 24.0, 0.90);
            if lip_moving {
                window.request_animation_frame();
            }
            return div()
                .size_full()
                .bg(rgba(0x00000000))
                .flex()
                .flex_col()
                .items_center()
                .child(self.render_resting_bar(t_secs))
                .into_any_element();
        }

        // VSync-locked analytical springs (120Hz/144Hz/240Hz via GPUI request_animation_frame,
        // automatically dropping to 0 FPS once settled so idle CPU stays near zero).
        let (y_omega, y_zeta) = if self.mode == HudMode::Tucking {
            (25.0, 0.94)
        } else {
            (21.0, 0.86)
        };
        let y_moving = step_px(&mut self.slide_y, dt, y_omega, y_zeta);
        let w_moving = step_px(&mut self.island_w, dt, 22.0, 0.88);
        let h_moving = step_px(&mut self.island_h, dt, 22.0, 0.88);

        if self.mode == HudMode::Tucking
            && (!y_moving || self.slide_y.value <= HUD_TOP_HIDDEN_Y + 1.5)
        {
            self.finish_tuck(cx);
            return div()
                .size_full()
                .bg(rgba(0x00000000))
                .flex()
                .flex_col()
                .items_center()
                .child(self.render_resting_bar(t_secs))
                .into_any_element();
        }

        // Shrink transparent canvas back to compact strip once collapse morph settles.
        if self.mode == HudMode::Compact
            && !h_moving
            && self.last_window_h > HUD_COMPACT_WIN_H + 1.0
        {
            self.ensure_window_state(HUD_COMPACT_WIN_H, false, cx);
        }

        let fade_active =
            self.mode == HudMode::Compact && self.unfurled_at.elapsed().as_secs_f32() < 0.14;
        let has_live_spinner = self.rows.iter().any(|r| {
            matches!(
                r.kind,
                HudKind::Run | HudKind::Plan | HudKind::Input | HudKind::Waiting
            )
        });
        if y_moving || w_moving || h_moving || fade_active || has_live_spinner {
            window.request_animation_frame();
        }

        let w = self.island_w.value.clamp(140.0, HUD_EXPANDED_W);
        let h = self.island_h.value.clamp(HUD_COMPACT_H, HUD_MAX_EXPANDED_H);
        let y = self.slide_y.value;
        let show_expanded = self.mode == HudMode::Expanded || h > HUD_COMPACT_H + 22.0;
        let radius = if show_expanded { 22.0 } else { 18.0 };
        let slide_alpha =
            ((y - HUD_TOP_HIDDEN_Y) / (HUD_TOP_REST_Y - HUD_TOP_HIDDEN_Y)).clamp(0.0, 1.0);

        let island = div()
            .id("hud-island")
            .flex_shrink_0()
            .mt(px(y))
            .w(px(w))
            .h(px(h))
            .opacity(slide_alpha)
            .rounded(px(radius))
            .bg(rgb(self.theme.tint(HUD_BG, 6)))
            .overflow_hidden()
            .when(self.mode == HudMode::Compact, |d| {
                d.cursor_pointer().on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, _, _, cx| {
                        view.expand(cx);
                    }),
                )
            })
            .child(if show_expanded {
                self.render_expanded_contents(t_secs, cx).into_any_element()
            } else {
                self.render_compact_contents(t_secs).into_any_element()
            });

        div()
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(|view, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    view.begin_tuck(cx);
                }
            }))
            .size_full()
            .font_family(FONT_UI)
            .bg(rgba(0x00000000))
            .flex()
            .flex_col()
            .items_center()
            .child(island)
            .into_any_element()
    }
}

fn render_step_item(step: &StepItem) -> impl IntoElement {
    let (badge, text_color, weight) = match step.status {
        StepStatus::Done => (
            div()
                .size(px(15.))
                .flex_shrink_0()
                .rounded_full()
                .bg(rgba(with_alpha(COLOR_RUN, 0x28)))
                .flex()
                .items_center()
                .justify_center()
                .font_family(FONT_ICON)
                .text_size(px(8.5))
                .text_color(rgb(COLOR_RUN))
                .child("\u{E73E}")
                .into_any_element(),
            HUD_TEXT_SECONDARY,
            FontWeight::NORMAL,
        ),
        StepStatus::InProgress => (
            div()
                .size(px(15.))
                .flex_shrink_0()
                .rounded_full()
                .border_1()
                .border_color(rgb(COLOR_INPUT))
                .flex()
                .items_center()
                .justify_center()
                .child(div().size(px(5.)).rounded_full().bg(rgb(COLOR_INPUT)))
                .into_any_element(),
            HUD_TEXT_PRIMARY,
            FontWeight::MEDIUM,
        ),
        StepStatus::Pending => (
            div()
                .size(px(15.))
                .flex_shrink_0()
                .rounded_full()
                .border_1()
                .border_color(rgba(0xFFFFFF2A))
                .into_any_element(),
            HUD_TEXT_MUTED,
            FontWeight::NORMAL,
        ),
        StepStatus::Skipped => (
            div()
                .size(px(15.))
                .flex_shrink_0()
                .rounded_full()
                .border_1()
                .border_color(rgba(0xFFFFFF22))
                .flex()
                .items_center()
                .justify_center()
                .child(div().w(px(6.)).h(px(1.)).bg(rgb(HUD_TEXT_MUTED)))
                .into_any_element(),
            HUD_TEXT_MUTED,
            FontWeight::NORMAL,
        ),
        StepStatus::Failed => (
            div()
                .size(px(15.))
                .flex_shrink_0()
                .rounded_full()
                .border_1()
                .border_color(rgb(0xF87171))
                .flex()
                .items_center()
                .justify_center()
                .child(div().size(px(5.)).rounded_full().bg(rgb(0xF87171)))
                .into_any_element(),
            0xFCA5A5,
            FontWeight::MEDIUM,
        ),
    };

    div()
        .w_full()
        .flex()
        .items_center()
        .gap(px(9.))
        .child(badge)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(12.5))
                .line_height(px(17.))
                .font_weight(weight)
                .text_color(rgb(text_color))
                .truncate()
                .child(step.title.clone()),
        )
}

fn render_step_progress_ring(ratio: f32, all_done: bool) -> impl IntoElement {
    div().size(px(12.)).flex_shrink_0().child(
        canvas(
            move |bounds, _, _| bounds,
            move |_, bounds, window, _| {
                let cx = f32::from(bounds.origin.x) + f32::from(bounds.size.width) * 0.5;
                let cy = f32::from(bounds.origin.y) + f32::from(bounds.size.height) * 0.5;
                paint_ring(cx, cy, 3.6, 5.1, 0.0, TAU, rgba(0xFFFFFF38), window);
                let sweep = (ratio.clamp(0.0, 1.0) * TAU).max(if ratio > 0.0 { 0.25 } else { 0.0 });
                if sweep > 0.0 {
                    let color = if all_done { COLOR_RUN } else { 0xFFFFFF };
                    paint_ring(
                        cx,
                        cy,
                        3.6,
                        5.1,
                        -FRAC_PI_2,
                        -FRAC_PI_2 + sweep,
                        rgb(color),
                        window,
                    );
                }
            },
        )
        .size_full(),
    )
}

fn render_state_indicator(kind: HudKind, t_secs: f32) -> impl IntoElement {
    div().size(px(16.)).flex_shrink_0().child(
        canvas(
            move |bounds, _, _| bounds,
            move |_, bounds, window, _| {
                paint_state_indicator(bounds, kind, t_secs, window);
            },
        )
        .size_full(),
    )
}

fn paint_state_indicator(bounds: Bounds<Pixels>, kind: HudKind, t: f32, window: &mut Window) {
    let cx = f32::from(bounds.origin.x) + f32::from(bounds.size.width) * 0.5;
    let cy = f32::from(bounds.origin.y) + f32::from(bounds.size.height) * 0.5;

    match kind {
        HudKind::Run => {
            paint_ring(cx, cy, 4.6, 6.2, 0.0, TAU, rgba(0xFFFFFF24), window);
            let head = -FRAC_PI_2 + (t * 3.4) % TAU;
            let segments = 10;
            let total_sweep = 1.95_f32;
            for i in 0..segments {
                let frac0 = i as f32 / segments as f32;
                let frac1 = (i + 1) as f32 / segments as f32;
                let a0 = head - total_sweep * (1.0 - frac0);
                let a1 = head - total_sweep * (1.0 - frac1);
                let alpha = (255.0 * (0.14 + 0.86 * frac1 * frac1)).round() as u8;
                paint_ring(
                    cx,
                    cy,
                    4.6,
                    6.2,
                    a0,
                    a1,
                    rgba(with_alpha(COLOR_RUN, alpha)),
                    window,
                );
            }
        }
        HudKind::Plan => {
            let pulse = 0.5 + 0.5 * (t * 2.4).sin();
            let r_outer = 5.6 + 1.0 * pulse;
            let outer_alpha = (255.0 * (0.28 + 0.34 * pulse)).round() as u8;
            paint_ring(
                cx,
                cy,
                r_outer - 1.3,
                r_outer,
                0.0,
                TAU,
                rgba(with_alpha(COLOR_PLAN, outer_alpha)),
                window,
            );
            paint_disc(cx, cy, 2.35, rgb(COLOR_PLAN), window);
        }
        HudKind::Input => {
            let cycle = (t / 2.1).fract();
            let ease = 1.0 - (1.0 - cycle).powi(3);
            let ping_r = 4.6 + 3.2 * ease;
            let ping_alpha = (255.0 * (1.0 - cycle) * 0.55).round() as u8;
            if ping_alpha > 4 {
                paint_ring(
                    cx,
                    cy,
                    (ping_r - 1.1).max(2.0),
                    ping_r,
                    0.0,
                    TAU,
                    rgba(with_alpha(COLOR_INPUT, ping_alpha)),
                    window,
                );
            }
            paint_ring(cx, cy, 3.8, 5.1, 0.0, TAU, rgb(COLOR_INPUT), window);
            paint_disc(cx, cy, 1.9, rgb(COLOR_INPUT), window);
        }
        HudKind::Done => {
            paint_disc(cx, cy, 6.2, rgba(with_alpha(COLOR_RUN, 0x26)), window);
            paint_ring(cx, cy, 4.9, 6.3, 0.0, TAU, rgb(COLOR_RUN), window);
            let mut check = PathBuilder::stroke(px(1.6));
            check.move_to(point(px(cx - 2.9), px(cy + 0.2)));
            check.line_to(point(px(cx - 0.8), px(cy + 2.3)));
            check.line_to(point(px(cx + 3.1), px(cy - 2.1)));
            if let Ok(path) = check.build() {
                window.paint_path(path, rgb(COLOR_RUN));
            }
        }
        HudKind::Waiting => {
            // Calm, slow-breathing hollow ring for passive external waits (e.g. watching a PR).
            let pulse = 0.5 + 0.5 * (t * 1.3).sin();
            let ring_alpha = (255.0 * (0.45 + 0.35 * pulse)).round() as u8;
            paint_ring(
                cx,
                cy,
                4.5,
                5.9,
                0.0,
                TAU,
                rgba(with_alpha(COLOR_WAITING, ring_alpha)),
                window,
            );
            paint_disc(
                cx,
                cy,
                1.7,
                rgba(with_alpha(COLOR_WAITING, (140.0 + 90.0 * pulse) as u8)),
                window,
            );
        }
        HudKind::Idle => {
            paint_ring(cx, cy, 4.5, 5.8, 0.0, TAU, rgba(0xFFFFFF44), window);
            paint_disc(cx, cy, 1.8, rgba(0xFFFFFF88), window);
        }
    }
}

fn paint_disc(cx: f32, cy: f32, r: f32, color: impl Into<gpui::Background>, window: &mut Window) {
    let steps = 20usize;
    let mut b = PathBuilder::fill();
    for i in 0..=steps {
        let a = (i as f32 / steps as f32) * TAU;
        let pt: Point<Pixels> = point(px(cx + r * a.cos()), px(cy + r * a.sin()));
        if i == 0 {
            b.move_to(pt);
        } else {
            b.line_to(pt);
        }
    }
    b.close();
    if let Ok(path) = b.build() {
        window.paint_path(path, color);
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_ring(
    cx: f32,
    cy: f32,
    r_inner: f32,
    r_outer: f32,
    start_rad: f32,
    end_rad: f32,
    color: impl Into<gpui::Background>,
    window: &mut Window,
) {
    let sweep = end_rad - start_rad;
    if sweep <= 0.001 {
        return;
    }
    let steps = ((sweep.abs() / TAU) * 32.0).ceil().clamp(6.0, 40.0) as usize;
    let mut b = PathBuilder::fill();
    for i in 0..=steps {
        let a = start_rad + sweep * (i as f32 / steps as f32);
        let pt: Point<Pixels> = point(px(cx + r_outer * a.cos()), px(cy + r_outer * a.sin()));
        if i == 0 {
            b.move_to(pt);
        } else {
            b.line_to(pt);
        }
    }
    for i in (0..=steps).rev() {
        let a = start_rad + sweep * (i as f32 / steps as f32);
        b.line_to(point(
            px(cx + r_inner * a.cos()),
            px(cy + r_inner * a.sin()),
        ));
    }
    b.close();
    if let Ok(path) = b.build() {
        window.paint_path(path, color);
    }
}

fn build_hud_rows(snap: &LiveAgentSnapshot, now_ms: i64, peek: bool) -> Vec<HudAgentRow> {
    let mut rows: Vec<HudAgentRow> = snap
        .active
        .iter()
        .map(|entry| HudAgentRow::from_active(entry, now_ms))
        .collect();

    if peek {
        for done in &snap.recent_completed {
            if now_ms.saturating_sub(done.completed_at_ms) <= HUD_RECENT_DONE_WINDOW_MS {
                rows.push(HudAgentRow::from_completed(done));
                if rows.len() >= HUD_MAX_VISIBLE_AGENTS {
                    break;
                }
            }
        }
    }

    rows.sort_by_key(|row| match row.kind {
        HudKind::Input => 0_u8,
        HudKind::Done => 1,
        HudKind::Run => 2,
        HudKind::Plan => 3,
        HudKind::Waiting => 4,
        HudKind::Idle => 5,
    });
    rows
}

fn over_resting_hud(monitor: &HudMonitor, x: i32, y: i32, width: f32) -> bool {
    if crate::hud_sensor::is_in_hot_zone(x, y, monitor.left, monitor.top, monitor.right) {
        return true;
    }
    let center = monitor.left + (monitor.right - monitor.left) / 2;
    let x = (x - center) as f32 / monitor.scale;
    let y = (y - monitor.top) as f32 / monitor.scale;
    (0.0..HUD_BAR_TOP + HUD_BAR_H).contains(&y) && x.abs() <= width / 2.0
}

fn estimate_compact_width(rows: &[HudAgentRow], today_cost_usd: Option<f64>) -> f32 {
    if let Some(primary) = rows.first() {
        let proj_chars = primary.project.chars().count().min(18) as f32;
        let status_chars = primary.kind.status_label().chars().count() as f32;
        let step_extra = if primary.steps.is_empty() { 0.0 } else { 38.0 };
        let dots_extra = rows.len().saturating_sub(1).min(4) as f32 * 10.0
            + if rows.len() > 1 { 8.0 } else { 0.0 };
        (108.0 + proj_chars * 7.2 + status_chars * 6.4 + step_extra + dots_extra)
            .clamp(216.0, HUD_EXPANDED_W)
    } else if today_cost_usd.is_some_and(|c| c > 0.0) {
        196.0
    } else {
        142.0
    }
}

fn step_px(spring: &mut SpringState, dt: f32, omega: f32, zeta: f32) -> bool {
    let moving = spring.step(dt, omega, zeta);
    if moving && (spring.value - spring.target).abs() < 0.25 && spring.velocity.abs() < 1.5 {
        spring.value = spring.target;
        spring.velocity = 0.0;
        return false;
    }
    moving
}

fn estimate_expanded_height(rows: &[HudAgentRow], expanded_steps: &BTreeSet<String>) -> f32 {
    let has_sub = rows.iter().any(|r| r.kind == HudKind::Input)
        || (rows.iter().any(|r| {
            r.kind != HudKind::Done && r.kind != HudKind::Idle && r.kind != HudKind::Waiting
        }) && rows.iter().any(|r| r.kind == HudKind::Waiting));
    let header_h: f32 = if has_sub { 54.0 } else { 46.0 };
    if rows.is_empty() {
        return (header_h + 158.0).clamp(196.0, HUD_MAX_EXPANDED_H);
    }
    let visible = rows.len().min(HUD_MAX_VISIBLE_AGENTS);
    let mut body_h = 8.0 + (visible.saturating_sub(1) as f32) * 2.0;
    for row in rows.iter().take(HUD_MAX_VISIBLE_AGENTS) {
        body_h += 51.0;
        if !row.steps.is_empty() {
            body_h += 32.0;
            if expanded_steps.contains(&row.id) {
                let visible_steps = row.steps.len() as f32;
                body_h += 22.0 + visible_steps * 22.0;
            }
        }
    }
    (header_h + body_h + 2.0).clamp(104.0, HUD_MAX_EXPANDED_H)
}

#[link(name = "winmm")]
unsafe extern "system" {
    fn PlaySoundW(psz_sound: *const u16, hmod: *mut core::ffi::c_void, fdw_sound: u32) -> i32;
}

const SND_ASYNC: u32 = 0x0001;
const SND_NODEFAULT: u32 = 0x0002;
const SND_MEMORY: u32 = 0x0004;

/// Plays a subtle, non-blocking in-memory glass chime when the top island auto-peeks.
fn play_hud_chime(kind: HudKind) {
    static DONE_WAV: OnceLock<Vec<u8>> = OnceLock::new();
    static INPUT_WAV: OnceLock<Vec<u8>> = OnceLock::new();

    let wav = match kind {
        HudKind::Input => INPUT_WAV
            .get_or_init(|| synthesize_chime_wav(&[(659.25, 0.0, 0.14), (880.00, 0.09, 0.22)])),
        _ => DONE_WAV
            .get_or_init(|| synthesize_chime_wav(&[(783.99, 0.0, 0.14), (1046.50, 0.085, 0.24)])),
    };

    // SAFETY: `wav` lives in a `'static` `OnceLock<Vec<u8>>`, so the PCM WAV buffer remains
    // valid for the entire duration of asynchronous `SND_MEMORY | SND_ASYNC` playback.
    unsafe {
        let _ = PlaySoundW(
            wav.as_ptr() as *const u16,
            core::ptr::null_mut(),
            SND_MEMORY | SND_ASYNC | SND_NODEFAULT,
        );
    }
}

/// Synthesizes a short 44.1 kHz 16-bit mono PCM WAV chime with soft cosine attack and
/// exponential decay (no clicks, no external audio assets).
fn synthesize_chime_wav(notes: &[(f32, f32, f32)]) -> Vec<u8> {
    const SAMPLE_RATE: u32 = 44_100;
    const AMPLITUDE: f32 = 0.24;
    let total_secs = notes
        .iter()
        .map(|(_, start, dur)| start + dur)
        .fold(0.0_f32, f32::max);
    let total_samples = ((total_secs * SAMPLE_RATE as f32).ceil() as usize).max(1);
    let data_bytes = (total_samples * 2) as u32;

    let mut buf = Vec::with_capacity(44 + data_bytes as usize);
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    buf.extend_from_slice(b"WAVE");
    buf.extend_from_slice(b"fmt ");
    buf.extend_from_slice(&16_u32.to_le_bytes());
    buf.extend_from_slice(&1_u16.to_le_bytes()); // PCM
    buf.extend_from_slice(&1_u16.to_le_bytes()); // mono
    buf.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    buf.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes());
    buf.extend_from_slice(&2_u16.to_le_bytes());
    buf.extend_from_slice(&16_u16.to_le_bytes());
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_bytes.to_le_bytes());

    for i in 0..total_samples {
        let t = i as f32 / SAMPLE_RATE as f32;
        let mut mixed = 0.0_f32;
        for &(freq, start, dur) in notes {
            if t >= start && t < start + dur {
                let local = t - start;
                let attack = (local / 0.006).min(1.0);
                let attack_smooth = 0.5 - 0.5 * (attack * PI).cos();
                let tail_fade = ((dur - local) / 0.012).min(1.0);
                let decay = (-local / (dur * 0.38)).exp();
                let env = attack_smooth * tail_fade * decay;
                let tone = (TAU * freq * local).sin() + 0.16 * (TAU * freq * 2.0 * local).sin();
                mixed += tone * env * AMPLITUDE;
            }
        }
        let sample = (mixed.clamp(-0.95, 0.95) * i16::MAX as f32).round() as i16;
        buf.extend_from_slice(&sample.to_le_bytes());
    }
    buf
}

fn extract_usage_cost_and_recent(
    cached: usage_cache::CachedUsage,
    today: &str,
) -> (Option<f64>, Vec<HudRecentItem>) {
    let cost = cached
        .bundle
        .week
        .daily
        .iter()
        .find(|d| d.date == today)
        .and_then(|d| d.estimated_cost_usd)
        .filter(|c| c.is_finite() && *c > 0.0);

    let mut sessions = cached.bundle.week.sessions;
    sessions.sort_by_key(|b| std::cmp::Reverse(b.last_seen_ms));
    let mut recent = Vec::new();
    for s in sessions.into_iter().take(6) {
        let provider_name = provider_display(&s.provider);
        let project = if s.project.trim().is_empty() {
            provider_name.clone()
        } else {
            s.project
        };
        let mut parts = Vec::new();
        if !s.primary_model.is_empty() {
            parts.push(s.primary_model);
        }
        if let Some(c) = s.estimated_cost_usd.filter(|c| c.is_finite() && *c > 0.0) {
            parts.push(format_cost((Some(c), s.cost_partial)));
        }
        if parts.is_empty() {
            parts.push("Recent session".to_string());
        }
        recent.push(HudRecentItem {
            provider_slug: s.provider,
            provider_name,
            project,
            subline: parts.join(" · "),
            last_seen_ms: s.last_seen_ms,
        });
    }
    (cost, recent)
}

fn merge_recent_history(
    live_snap: Option<&LiveAgentSnapshot>,
    usage_recent: &[HudRecentItem],
) -> Vec<HudRecentItem> {
    let mut recent: Vec<HudRecentItem> = Vec::with_capacity(usage_recent.len() + 6);
    if let Some(snap) = live_snap {
        for done in &snap.recent_completed {
            let mut parts = Vec::new();
            if let Some(agent) = done.agent.as_deref().filter(|s| !s.is_empty()) {
                parts.push(agent.to_string());
            }
            if done.duration_ms > 0 {
                parts.push(format_duration_short(done.duration_ms));
            }
            if parts.is_empty() {
                parts.push("Completed run".to_string());
            }
            recent.push(HudRecentItem {
                provider_slug: done.provider_slug.clone(),
                provider_name: done.provider_name.clone(),
                project: done.project.clone(),
                subline: parts.join(" · "),
                last_seen_ms: done.completed_at_ms,
            });
        }
    }
    recent.extend(usage_recent.iter().cloned());

    recent.sort_by_key(|b| std::cmp::Reverse(b.last_seen_ms));
    // Keep distinct recent entries (avoid showing back-to-back duplicate runs for same project).
    let mut deduped: Vec<HudRecentItem> = Vec::new();
    for item in recent {
        let dup = deduped.iter().any(|existing| {
            existing.provider_slug == item.provider_slug
                && existing.project == item.project
                && existing.last_seen_ms.abs_diff(item.last_seen_ms) < 60_000
        });
        if !dup {
            deduped.push(item);
            if deduped.len() >= 3 {
                break;
            }
        }
    }

    deduped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suppression_filter_rejects_short_pulses_and_hides_sustained_drags_or_fullscreen() {
        let mut filter = HudSuppressionFilter::default();
        let clear = HudSuppressionSignal::default();
        let transient = HudSuppressionSignal {
            immediate_fullscreen: false,
            transient_candidate: true,
        };
        let fullscreen = HudSuppressionSignal {
            immediate_fullscreen: true,
            transient_candidate: false,
        };

        // Brief titlebar click or single-sample QUNS_BUSY blip (< 200ms) never hides the bar.
        assert!(!filter.update(transient, 1_000));
        assert!(filter.is_pending_or_hidden());
        assert!(!filter.update(transient, 1_100));
        assert!(!filter.update(clear, 1_180));
        assert!(!filter.is_pending_or_hidden());

        // Repeated short pulses must not accumulate across clear gaps.
        assert!(!filter.update(transient, 1_300));
        assert!(!filter.update(clear, 1_420));
        assert!(!filter.update(transient, 1_500));
        assert!(!filter.update(clear, 1_650));

        // Sustained window move/size drag (>= 200ms) hides cleanly and recovers immediately.
        assert!(!filter.update(transient, 2_000));
        assert!(!filter.update(transient, 2_199));
        assert!(filter.update(transient, 2_200));
        assert!(filter.update(transient, 2_600));
        assert!(!filter.update(clear, 2_700));
        assert!(!filter.is_pending_or_hidden());

        // Unambiguous D3D fullscreen or presentation mode hides immediately without onset lag.
        assert!(filter.update(fullscreen, 3_000));
        // Downgrading directly to a transient signal keeps it hidden without a visible flash.
        assert!(filter.update(transient, 3_100));
        assert!(!filter.update(clear, 3_200));

        // Reset clears both hidden and pending states.
        assert!(filter.update(fullscreen, 4_000));
        filter.reset();
        assert!(!filter.hidden);
        assert!(!filter.is_pending_or_hidden());
    }

    #[test]
    fn resting_hover_covers_the_scaled_bar_but_stops_below_it() {
        let monitor = HudMonitor {
            left: 0,
            top: 0,
            right: 2880,
            scale: 1.75,
        };
        assert!(over_resting_hud(&monitor, 1440, 11, HUD_BAR_W));
        assert!(over_resting_hud(&monitor, 1350, 11, HUD_BAR_HOVER_W));
        assert!(!over_resting_hud(&monitor, 1350, 11, HUD_BAR_W));
        assert!(!over_resting_hud(&monitor, 1380, 28, HUD_BAR_HOVER_W));
    }

    fn sample_entry(id: &str, phase: &str, steps: Vec<StepItem>) -> LiveAgentEntry {
        LiveAgentEntry {
            id: id.into(),
            provider_slug: "t3-code".into(),
            provider_name: "T3 Code".into(),
            project: "Discodex".into(),
            project_stack: Some("Rust".into()),
            current_file: Some("hud.rs".into()),
            current_language: Some("Rust".into()),
            activity: "Editing files".into(),
            phase: phase.into(),
            agent: None,
            started_at_ms: 1_000,
            last_activity_ms: 5_000,
            active_tools_count: 1,
            steps,
        }
    }

    #[test]
    fn hud_rows_rank_input_before_done_run_and_plan() {
        let snap = LiveAgentSnapshot {
            updated_at_ms: 10_000,
            active: vec![
                sample_entry("wait", "Waiting", vec![]),
                sample_entry("plan", "Thinking", vec![]),
                sample_entry("run", "Running tools", vec![]),
                sample_entry("input", "Needs input", vec![]),
            ],
            recent_completed: vec![CompletedAgentEntry {
                id: "done-1".into(),
                provider_slug: "claude-code".into(),
                provider_name: "Claude Code".into(),
                project: "API".into(),
                agent: None,
                started_at_ms: 1_000,
                completed_at_ms: 9_000,
                duration_ms: 8_000,
                steps: vec![],
            }],
        };

        let rows = build_hud_rows(&snap, 10_000, true);
        let kinds: Vec<HudKind> = rows.iter().map(|r| r.kind).collect();
        assert_eq!(
            kinds,
            vec![
                HudKind::Input,
                HudKind::Done,
                HudKind::Run,
                HudKind::Plan,
                HudKind::Waiting,
            ]
        );

        // Outside an auto-peek, completed runs do not linger in active HUD rows.
        let idle_snap = LiveAgentSnapshot {
            updated_at_ms: 10_000,
            active: vec![],
            recent_completed: snap.recent_completed,
        };
        assert!(build_hud_rows(&idle_snap, 10_000, false).is_empty());
        assert_eq!(build_hud_rows(&idle_snap, 10_000, true).len(), 1);
    }

    #[test]
    fn expanded_height_grows_when_steps_checklist_opens() {
        let steps = vec![
            StepItem {
                title: "Audit handlers".into(),
                status: StepStatus::Done,
            },
            StepItem {
                title: "Fix bugs".into(),
                status: StepStatus::InProgress,
            },
        ];
        let snap = LiveAgentSnapshot {
            updated_at_ms: 10_000,
            active: vec![sample_entry("run-1", "Running tools", steps)],
            recent_completed: vec![],
        };
        let rows = build_hud_rows(&snap, 10_000, false);
        let collapsed_h = estimate_expanded_height(&rows, &BTreeSet::new());
        let mut expanded = BTreeSet::new();
        expanded.insert("run-1".to_string());
        let open_h = estimate_expanded_height(&rows, &expanded);
        assert!(open_h > collapsed_h + 40.0);
    }

    #[test]
    fn synthesized_hud_chime_produces_valid_pcm_wav() {
        let wav = synthesize_chime_wav(&[(783.99, 0.0, 0.14), (1046.50, 0.085, 0.24)]);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[12..16], b"fmt ");
        assert_eq!(&wav[36..40], b"data");
        let data_len = u32::from_le_bytes(wav[40..44].try_into().unwrap()) as usize;
        assert_eq!(wav.len(), 44 + data_len);
        assert!(data_len > 10_000);
        // Ensure audible non-zero samples without clipping.
        let peak = wav[44..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| i16::from_le_bytes(c).unsigned_abs())
            .max()
            .unwrap_or(0);
        assert!(peak > 1_000 && peak < 25_000);
    }
}
