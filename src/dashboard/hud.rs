//! Top-Edge Dynamic Island HUD (`--hud` / `--hud --peek`).
//!
//! The click-through strip at the top of the active monitor shows one colored
//! segment per visible agent. Dwelling at the edge widens the strip and opens
//! the HUD without stealing focus. Fullscreen apps and drags hide the strip.

mod chime;
mod data;
mod expanded;
mod indicators;
mod layout;
mod render;

use chime::play_hud_chime;
use data::{build_hud_rows, extract_usage_cost_and_recent, merge_recent_history};
use layout::{estimate_compact_width, over_resting_hud};

use std::{
    collections::BTreeSet,
    io,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use super::{
    spring::SpringState,
    theme::Assets,
    window::{
        HudMonitor, HudPeekEvent, HudSuppressionSignal, acquire_hud_mutex, configure_hud_window,
        cursor_bezel_state, hud_suppression_signal, is_any_mouse_button_down,
        is_cursor_near_island, is_hud_suppressed, is_primary_mouse_down, position_hud_window,
        set_hud_visible,
    },
};
use crate::{
    appearance::Theme,
    config::{AppConfig, HudSettings, NotificationSettings},
    events::StepItem,
    hud_sensor::EdgeDwellTracker,
    live_agents::{self, LiveAgentSnapshot},
    usage_cache,
};
use gpui::{
    App, Application, Bounds, Context, FocusHandle, RenderImage, Timer, TitlebarOptions, Window,
    WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions, point, prelude::*, px,
    size,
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
const HUD_MAX_RECENT_ITEMS: usize = 3;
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

#[derive(Clone, Debug)]
struct HudRecentItem {
    provider_slug: String,
    provider_name: String,
    project: String,
    subline: String,
    last_seen_ms: i64,
}

struct HudHeader {
    title: String,
    subtitle: Option<String>,
    subtitle_color: u32,
}

impl HudHeader {
    fn new(rows: &[HudAgentRow], history: &[HudRecentItem]) -> Self {
        let mut working = 0;
        let mut waiting = 0;
        let mut needs_input = 0;
        for row in rows {
            match row.kind {
                HudKind::Input => {
                    working += 1;
                    needs_input += 1;
                }
                HudKind::Run | HudKind::Plan => working += 1,
                HudKind::Waiting => waiting += 1,
                HudKind::Done | HudKind::Idle => {}
            }
        }
        let recent = rows.is_empty() && !history.is_empty();
        let title = if working == 1 {
            "1 agent working".into()
        } else if working > 1 {
            format!("{working} agents working")
        } else if waiting == 1 {
            "1 agent waiting".into()
        } else if waiting > 1 {
            format!("{waiting} agents waiting")
        } else if !rows.is_empty() {
            "Recently finished".into()
        } else if recent {
            "Recent history".into()
        } else {
            "No active agents".into()
        };
        let (subtitle, subtitle_color) = if needs_input > 0 {
            (
                Some(format!("{needs_input} waiting on you")),
                COLOR_INPUT_TEXT,
            )
        } else if working > 0 && waiting > 0 {
            (Some(format!("{waiting} waiting")), COLOR_WAITING)
        } else {
            (recent.then(|| "No active runs".into()), HUD_TEXT_MUTED)
        };
        Self {
            title,
            subtitle,
            subtitle_color,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HudMode {
    Resting,
    Compact,
    Expanded,
    Tucking,
}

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
    cached_usage_recent: Vec<HudRecentItem>,
    hud_settings: HudSettings,
    notifications: NotificationSettings,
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

fn chime_allowed(kind: HudKind, hud: &HudSettings, alerts: &NotificationSettings) -> bool {
    hud.sound
        && match kind {
            HudKind::Input => alerts.sound_on_input,
            _ => alerts.sound_on_complete,
        }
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
        let notifications = config.notifications;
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
        let (today_cost_usd, cached_usage_recent, usage_stamp) =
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
        let primary_kind = rows.first().map(|r| r.kind).unwrap_or(HudKind::Done);
        if peek && !initial_suppressed && chime_allowed(primary_kind, &hud_settings, &notifications)
        {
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
            cached_usage_recent,
            theme,
            pet: hud_settings.resolved_pet(theme).load(),
            pet_frame: 0,
            hud_settings,
            notifications,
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
        if peek {
            self.play_peek_chime();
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
        self.rows.retain(|row| row.kind != HudKind::Done);
        self.dwell_progress = 0.0;
        self.lip_w.snap_to(HUD_BAR_W);
        self.dwell.disarm_until_exit();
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

        if self.pet.is_some() && matches!(self.mode, HudMode::Compact | HudMode::Expanded) {
            let frame = self.current_pet_frame();
            if frame != self.pet_frame {
                self.pet_frame = frame;
                data_changed = true;
            }
        }

        if self
            .peek_event
            .as_ref()
            .is_some_and(HudPeekEvent::poll_signaled)
            && self.hud_settings.auto_peek
            && !is_hud_suppressed()
        {
            self.handle_peek(now, cx);
            return true;
        }

        if self.mode == HudMode::Resting {
            self.tick_resting(now, data_changed, cx);
            return true;
        }

        self.resting_in_zone = false;
        self.suppression.reset();
        self.set_suppressed(false, cx);

        if self.mode == HudMode::Tucking {
            if self.slide_y.value <= HUD_TOP_HIDDEN_Y + 1.5 {
                self.finish_tuck(cx);
                cx.notify();
            }
            return true;
        }

        let tuck = match self.mode {
            HudMode::Compact => self.compact_timeout_elapsed(now),
            HudMode::Expanded => self.clicked_outside(),
            HudMode::Resting | HudMode::Tucking => false,
        };
        if tuck {
            self.begin_tuck(cx);
        } else if data_changed {
            cx.notify();
        }
        true
    }

    fn play_peek_chime(&self) {
        let kind = self
            .rows
            .first()
            .map(|row| row.kind)
            .unwrap_or(HudKind::Done);
        if chime_allowed(kind, &self.hud_settings, &self.notifications) {
            play_hud_chime(kind);
        }
    }

    fn handle_peek(&mut self, now: Instant, cx: &mut Context<Self>) {
        match self.mode {
            HudMode::Resting | HudMode::Tucking => self.unfurl(true, cx),
            HudMode::Compact | HudMode::Expanded => {
                if self.mode == HudMode::Compact {
                    self.show_recent_done = true;
                    self.peek_started_at = now;
                }
                self.reload_live(true, true, cx);
                self.play_peek_chime();
                cx.notify();
            }
        }
    }

    fn set_suppressed(&mut self, suppressed: bool, cx: &mut Context<Self>) {
        if suppressed != self.fullscreen_hidden {
            self.fullscreen_hidden = suppressed;
            let visible = !suppressed;
            cx.foreground_executor()
                .spawn(async move {
                    set_hud_visible(visible);
                })
                .detach();
        }
    }

    fn tick_resting(&mut self, now: Instant, data_changed: bool, cx: &mut Context<Self>) {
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
        self.set_suppressed(suppressed, cx);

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
            return;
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
    }

    fn cursor_near(&self, padding: f32) -> bool {
        is_cursor_near_island(
            &self.monitor,
            self.island_w.value,
            self.slide_y.value.max(0.0),
            self.island_h.value,
            padding,
        )
    }

    fn compact_timeout_elapsed(&mut self, now: Instant) -> bool {
        if self.cursor_near(18.0) {
            if self.peek_mode {
                self.peek_hovered = true;
            }
            self.left_hover_at = None;
            return false;
        }
        if self.peek_mode && !self.peek_hovered {
            return now.duration_since(self.peek_started_at)
                >= Duration::from_millis(HUD_AUTO_PEEK_MS);
        }
        let since = *self.left_hover_at.get_or_insert(now);
        now.duration_since(since) >= Duration::from_millis(HUD_LEAVE_GRACE_MS)
    }

    fn clicked_outside(&mut self) -> bool {
        let mouse_down = is_primary_mouse_down();
        let outside = !self.cursor_near(4.0);
        if mouse_down && outside && !self.was_outside_mouse_down {
            return true;
        }
        self.was_outside_mouse_down = mouse_down && outside;
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use super::layout::estimate_expanded_height;
    use crate::{
        events::StepStatus,
        live_agents::{CompletedAgentEntry, LiveAgentEntry},
    };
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

        assert!(!filter.update(transient, 1_000));
        assert!(filter.is_pending_or_hidden());
        assert!(!filter.update(transient, 1_100));
        assert!(!filter.update(clear, 1_180));
        assert!(!filter.is_pending_or_hidden());

        assert!(!filter.update(transient, 1_300));
        assert!(!filter.update(clear, 1_420));
        assert!(!filter.update(transient, 1_500));
        assert!(!filter.update(clear, 1_650));

        assert!(!filter.update(transient, 2_000));
        assert!(!filter.update(transient, 2_199));
        assert!(filter.update(transient, 2_200));
        assert!(filter.update(transient, 2_600));
        assert!(!filter.update(clear, 2_700));
        assert!(!filter.is_pending_or_hidden());

        assert!(filter.update(fullscreen, 3_000));
        assert!(filter.update(transient, 3_100));
        assert!(!filter.update(clear, 3_200));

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
            alerts: Vec::new(),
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

        let idle_snap = LiveAgentSnapshot {
            updated_at_ms: 10_000,
            active: vec![],
            recent_completed: snap.recent_completed,
            alerts: Vec::new(),
        };
        assert!(build_hud_rows(&idle_snap, 10_000, false).is_empty());
        assert_eq!(build_hud_rows(&idle_snap, 10_000, true).len(), 1);
    }

    #[test]
    fn expanded_header_tracks_input_and_passive_waiting() {
        let snap = LiveAgentSnapshot {
            updated_at_ms: 10_000,
            active: vec![
                sample_entry("wait", "Waiting", vec![]),
                sample_entry("run", "Running tools", vec![]),
                sample_entry("input", "Needs input", vec![]),
            ],
            recent_completed: vec![],
            alerts: Vec::new(),
        };
        let rows = build_hud_rows(&snap, 10_000, false);
        let header = HudHeader::new(&rows, &[]);
        assert_eq!(header.title, "2 agents working");
        assert_eq!(header.subtitle.as_deref(), Some("1 waiting on you"));
        assert_eq!(header.subtitle_color, COLOR_INPUT_TEXT);

        let active = &rows[1..];
        let header = HudHeader::new(active, &[]);
        assert_eq!(header.title, "1 agent working");
        assert_eq!(header.subtitle.as_deref(), Some("1 waiting"));
        assert_eq!(header.subtitle_color, COLOR_WAITING);
        assert_eq!(
            estimate_expanded_height(active, &[], &BTreeSet::new()),
            168.0
        );

        let waiting = &rows[2..];
        let header = HudHeader::new(waiting, &[]);
        assert_eq!(header.title, "1 agent waiting");
        assert!(header.subtitle.is_none());
        assert_eq!(
            estimate_expanded_height(waiting, &[], &BTreeSet::new()),
            107.0
        );
    }

    #[test]
    fn recent_history_keeps_the_latest_per_provider_project_within_one_minute() {
        let item = |provider: &str, project: &str, last_seen_ms| HudRecentItem {
            provider_slug: provider.into(),
            provider_name: provider.into(),
            project: project.into(),
            subline: String::new(),
            last_seen_ms,
        };
        let recent = merge_recent_history(
            None,
            &[
                item("t3", "api", 60_001),
                item("t3", "api", 120_000),
                item("codex", "api", 119_000),
                item("t3", "api", 60_000),
            ],
        );
        assert_eq!(
            recent.iter().map(|i| i.last_seen_ms).collect::<Vec<_>>(),
            [120_000, 119_000, 60_000]
        );
        let header = HudHeader::new(&[], &recent);
        assert_eq!(header.title, "Recent history");
        assert_eq!(header.subtitle.as_deref(), Some("No active runs"));
        assert_eq!(header.subtitle_color, HUD_TEXT_MUTED);
        assert_eq!(
            estimate_expanded_height(&[], &recent, &BTreeSet::new()),
            254.0
        );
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
            alerts: Vec::new(),
        };
        let rows = build_hud_rows(&snap, 10_000, false);
        let collapsed_h = estimate_expanded_height(&rows, &[], &BTreeSet::new());
        let mut expanded = BTreeSet::new();
        expanded.insert("run-1".to_string());
        let open_h = estimate_expanded_height(&rows, &[], &expanded);
        assert!(open_h > collapsed_h + 40.0);
    }
}
