//! Top-Edge Dynamic Island HUD (`--hud` / `--hud --peek`).
//!
//! Renders a pure `#000000`, zero-clutter Apple Calm island anchored to the top
//! center of the active monitor. Invisible (`0px`) at rest, emerges smoothly on
//! bezel dwell or auto-peek without stealing window focus, morphs smoothly into
//! an expanded multi-agent drawer on click, blends dark-plate provider logos
//! seamlessly into pitch black, and shows collapsible step checklists when
//! reported by the active harness.

use std::{
    collections::BTreeSet,
    f32::consts::{FRAC_PI_2, TAU},
    io,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use gpui::{
    App, Application, Bounds, Context, FocusHandle, FontWeight, IntoElement, KeyDownEvent,
    MouseButton, ObjectFit, PathBuilder, Pixels, Point, Render, Timer, Window,
    WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions, canvas, div, img, point,
    prelude::*, px, rgb, rgba, size,
};

use super::{
    chart_math::SpringState,
    theme::{Assets, FONT_ICON, FONT_MONO, FONT_UI, provider_display, with_alpha},
    window::{
        HudMonitor, acquire_hud_mutex, configure_hud_window, is_cursor_near_island,
        is_primary_mouse_down, position_hud_window, show_workbench,
    },
};
use crate::{
    events::{StepItem, StepStatus, StepSummary},
    live_agents::{
        self, CompletedAgentEntry, LiveAgentEntry, LiveAgentSnapshot, format_duration_short,
    },
    usage_cache,
};

const HUD_WINDOW_W: f32 = 396.0;
const HUD_COMPACT_WIN_H: f32 = 66.0;
const HUD_COMPACT_H: f32 = 40.0;
const HUD_EXPANDED_W: f32 = 376.0;
const HUD_TOP_REST_Y: f32 = 10.0;
const HUD_TOP_HIDDEN_Y: f32 = -48.0;
const HUD_LEAVE_GRACE_MS: u64 = 440;
const HUD_AUTO_PEEK_MS: u64 = 3_000;
const HUD_RECENT_DONE_WINDOW_MS: i64 = 20_000;
const HUD_REFRESH_INTERVAL_MS: u64 = 500;
const HUD_MAX_VISIBLE_AGENTS: usize = 6;
const HUD_MAX_EXPANDED_H: f32 = 540.0;

const COLOR_RUN: u32 = 0x3EE08F;
const COLOR_PLAN: u32 = 0xF5B74A;
const COLOR_INPUT: u32 = 0x7AA2FF;
const COLOR_INPUT_TEXT: u32 = 0x8FB3FF;
const COLOR_IDLE: u32 = 0x8E8E93;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HudKind {
    Input,
    Done,
    Run,
    Plan,
    Idle,
}

impl HudKind {
    fn from_phase(phase: &str) -> Self {
        match phase {
            "Needs input" => Self::Input,
            "Running tools" => Self::Run,
            _ => Self::Plan,
        }
    }

    fn status_label(self) -> &'static str {
        match self {
            Self::Input => "Needs input",
            Self::Done => "Done",
            Self::Run => "Running",
            Self::Plan => "Planning",
            Self::Idle => "Idle",
        }
    }

    fn accent(self) -> u32 {
        match self {
            Self::Input => COLOR_INPUT,
            Self::Done | Self::Run => COLOR_RUN,
            Self::Plan => COLOR_PLAN,
            Self::Idle => COLOR_IDLE,
        }
    }

    fn text_accent(self) -> u32 {
        match self {
            Self::Input => COLOR_INPUT_TEXT,
            Self::Done | Self::Run => COLOR_RUN,
            Self::Plan => COLOR_PLAN,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HudMode {
    Compact,
    Expanded,
    Exiting,
}

pub fn run_hud(peek: bool) -> Result<(), Box<dyn std::error::Error>> {
    let Some(_guard) = acquire_hud_mutex()? else {
        return Ok(());
    };
    let monitor = HudMonitor::for_cursor();
    let error = Arc::new(Mutex::new(None));
    let result = error.clone();

    Application::new().run(move |cx: &mut App| {
        let bounds = Bounds::new(
            point(px(0.), px(0.)),
            size(px(HUD_WINDOW_W), px(HUD_COMPACT_WIN_H)),
        );
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: None,
            focus: false,
            show: false,
            kind: WindowKind::PopUp,
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            window_background: WindowBackgroundAppearance::Transparent,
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

        configure_hud_window(&monitor, HUD_WINDOW_W, HUD_COMPACT_WIN_H, 0.0);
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
    live_path: Option<PathBuf>,
    rows: Vec<HudAgentRow>,
    today_cost_usd: Option<f64>,
    mode: HudMode,
    peek_mode: bool,
    peek_hovered: bool,
    expanded_steps: BTreeSet<String>,
    opened_at: Instant,
    last_frame: Instant,
    last_refresh: Instant,
    left_hover_at: Option<Instant>,
    last_window_h: f32,
    was_outside_mouse_down: bool,
    slide_y: SpringState,
    island_w: SpringState,
    island_h: SpringState,
}

impl HudView {
    fn new(_window: &mut Window, cx: &mut Context<Self>, monitor: HudMonitor, peek: bool) -> Self {
        let live_path = live_agents::resolve_default_live_path().ok();
        let today_cost_usd = load_today_cost_usd();
        let now_ms = crate::now_ms();
        let rows = live_path
            .as_deref()
            .and_then(live_agents::load_live_snapshot_checked)
            .map(|snap| build_hud_rows(&snap, now_ms, peek))
            .unwrap_or_default();

        let compact_w = estimate_compact_width(&rows, today_cost_usd);
        let mut slide_y = SpringState::default();
        slide_y.snap_to(HUD_TOP_HIDDEN_Y);
        slide_y.set_target(HUD_TOP_REST_Y);

        let mut island_w = SpringState::default();
        island_w.snap_to(compact_w);

        let mut island_h = SpringState::default();
        island_h.snap_to(HUD_COMPACT_H);

        let now = Instant::now();
        let view = Self {
            focus_handle: cx.focus_handle(),
            assets: Assets::load(),
            monitor,
            live_path,
            rows,
            today_cost_usd,
            mode: HudMode::Compact,
            peek_mode: peek,
            peek_hovered: false,
            expanded_steps: BTreeSet::new(),
            opened_at: now,
            last_frame: now,
            last_refresh: now,
            left_hover_at: None,
            last_window_h: HUD_COMPACT_WIN_H,
            was_outside_mouse_down: false,
            slide_y,
            island_w,
            island_h,
        };

        cx.spawn(async move |this, cx| {
            loop {
                Timer::after(Duration::from_millis(16)).await;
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

    fn reload_live(&mut self, cx: &mut Context<Self>) {
        let now_ms = crate::now_ms();
        if let Some(path) = self.live_path.as_deref()
            && let Some(snap) = live_agents::load_live_snapshot_checked(path)
        {
            self.rows = build_hud_rows(&snap, now_ms, self.peek_mode);
        }
        let valid_ids: BTreeSet<&str> = self.rows.iter().map(|r| r.id.as_str()).collect();
        self.expanded_steps
            .retain(|id| valid_ids.contains(id.as_str()));
        self.sync_targets(cx);
    }

    fn compact_target_width(&self) -> f32 {
        estimate_compact_width(&self.rows, self.today_cost_usd)
    }

    fn expanded_target_height(&self) -> f32 {
        estimate_expanded_height(&self.rows, &self.expanded_steps)
    }

    fn sync_targets(&mut self, cx: &mut Context<Self>) {
        match self.mode {
            HudMode::Compact => {
                self.slide_y.set_target(HUD_TOP_REST_Y);
                self.island_w.set_target(self.compact_target_width());
                self.island_h.set_target(HUD_COMPACT_H);
            }
            HudMode::Expanded => {
                let target_h = self.expanded_target_height();
                self.slide_y.set_target(HUD_TOP_REST_Y);
                self.island_w.set_target(HUD_EXPANDED_W);
                self.island_h.set_target(target_h);
                self.ensure_window_height((target_h + 26.0).max(HUD_COMPACT_WIN_H), cx);
            }
            HudMode::Exiting => {
                self.slide_y.set_target(HUD_TOP_HIDDEN_Y);
            }
        }
    }

    /// Defers Win32 `SetWindowPos` onto GPUI's foreground executor so `WM_SIZE` never
    /// re-enters `Window::bounds_changed` while `App` is borrowed by an event or timer handler.
    fn ensure_window_height(&mut self, desired_h: f32, cx: &mut Context<Self>) {
        if (self.last_window_h - desired_h).abs() >= 1.5 {
            self.last_window_h = desired_h;
            let monitor = self.monitor;
            cx.foreground_executor()
                .spawn(async move {
                    position_hud_window(&monitor, HUD_WINDOW_W, desired_h, 0.0);
                })
                .detach();
        }
    }

    fn expand(&mut self, cx: &mut Context<Self>) {
        if self.mode == HudMode::Exiting {
            return;
        }
        self.mode = HudMode::Expanded;
        self.peek_mode = false;
        self.left_hover_at = None;
        self.sync_targets(cx);
        cx.notify();
    }

    fn collapse(&mut self, cx: &mut Context<Self>) {
        if self.mode != HudMode::Expanded {
            return;
        }
        self.mode = HudMode::Compact;
        self.left_hover_at = None;
        self.sync_targets(cx);
        cx.notify();
    }

    fn begin_exit(&mut self, cx: &mut Context<Self>) {
        if self.mode == HudMode::Exiting {
            return;
        }
        self.mode = HudMode::Exiting;
        self.slide_y.set_target(HUD_TOP_HIDDEN_Y);
        cx.notify();
    }

    fn toggle_steps(&mut self, id: String, cx: &mut Context<Self>) {
        if !self.expanded_steps.remove(&id) {
            self.expanded_steps.insert(id);
        }
        self.sync_targets(cx);
        cx.notify();
    }

    fn on_tick(&mut self, cx: &mut Context<Self>) -> bool {
        let now = Instant::now();
        let dt = now.duration_since(self.last_frame).as_secs_f32().min(0.05);
        self.last_frame = now;

        if now.duration_since(self.last_refresh) >= Duration::from_millis(HUD_REFRESH_INTERVAL_MS) {
            self.last_refresh = now;
            self.reload_live(cx);
        }

        // Apple Calm spring physics: weighted deceleration on enter/morph, crisp tuck on exit.
        let (y_omega, y_zeta) = if self.mode == HudMode::Exiting {
            (12.5, 0.98)
        } else {
            (9.2, 0.88)
        };
        let y_moving = self.slide_y.step(dt, y_omega, y_zeta);
        let w_moving = self.island_w.step(dt, 10.5, 0.88);
        let h_moving = self.island_h.step(dt, 10.5, 0.88);

        if self.mode == HudMode::Exiting {
            if !y_moving || self.slide_y.value <= HUD_TOP_HIDDEN_Y + 1.5 {
                cx.quit();
                return false;
            }
            cx.notify();
            return true;
        }

        // Shrink transparent canvas back to compact strip once collapse morph settles.
        if self.mode == HudMode::Compact
            && !h_moving
            && self.last_window_h > HUD_COMPACT_WIN_H + 1.0
        {
            self.ensure_window_height(HUD_COMPACT_WIN_H, cx);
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
                            self.begin_exit(cx);
                            return true;
                        }
                    } else if now.duration_since(self.opened_at)
                        >= Duration::from_millis(HUD_AUTO_PEEK_MS)
                    {
                        self.begin_exit(cx);
                        return true;
                    }
                } else if near {
                    self.left_hover_at = None;
                } else {
                    let since = *self.left_hover_at.get_or_insert(now);
                    if now.duration_since(since) >= Duration::from_millis(HUD_LEAVE_GRACE_MS) {
                        self.begin_exit(cx);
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
                    self.begin_exit(cx);
                    return true;
                }
                self.was_outside_mouse_down = mouse_down && outside;
            }
            HudMode::Exiting => {}
        }

        let _ = (y_moving, w_moving, h_moving);
        cx.notify();
        true
    }

    fn render_compact_contents(&self, t_secs: f32) -> impl IntoElement {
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
                .px(px(14.))
                .flex()
                .items_center()
                .gap(px(9.))
                .child(render_state_indicator(primary.kind, t_secs))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(0xFFFFFF))
                                .truncate()
                                .child(primary.project.clone()),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(11.5))
                                .text_color(rgb(if primary.kind == HudKind::Input {
                                    COLOR_INPUT_TEXT
                                } else {
                                    0x8E8E93
                                }))
                                .child(primary.kind.status_label()),
                        )
                        .when_some(step_chip, |d, chip| {
                            d.child(
                                div()
                                    .flex_shrink_0()
                                    .px(px(5.5))
                                    .py(px(1.))
                                    .rounded(px(99.))
                                    .bg(rgba(0xFFFFFF14))
                                    .font_family(FONT_MONO)
                                    .text_size(px(10.))
                                    .text_color(rgb(0xD1D1D6))
                                    .child(chip),
                            )
                        }),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .font_family(FONT_MONO)
                        .text_size(px(11.5))
                        .text_color(rgb(0x98989D))
                        .child(format_duration_short(primary.elapsed_ms)),
                )
                .when(!secondary_dots.is_empty(), |d| {
                    d.child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .children(
                                secondary_dots.into_iter().map(|color| {
                                    div().size(px(6.)).rounded(px(99.)).bg(rgb(color))
                                }),
                            ),
                    )
                })
                .into_any_element()
        } else {
            let spend = self
                .today_cost_usd
                .filter(|c| *c > 0.0)
                .map(|c| format!("${c:.2} today"));
            div()
                .size_full()
                .px(px(14.))
                .flex()
                .items_center()
                .gap(px(9.))
                .child(
                    img(self.assets.brand.clone())
                        .size(px(16.))
                        .rounded(px(4.))
                        .object_fit(ObjectFit::Contain),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(0xFFFFFF))
                        .child("Discodex"),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(rgb(0x8E8E93))
                        .child("Idle"),
                )
                .when_some(spend, |d, label| {
                    d.child(
                        div()
                            .ml_auto()
                            .font_family(FONT_MONO)
                            .text_size(px(11.))
                            .text_color(rgb(0x98989D))
                            .child(label),
                    )
                })
                .into_any_element()
        }
    }

    fn render_expanded_contents(&self, t_secs: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let active_count = self
            .rows
            .iter()
            .filter(|r| r.kind != HudKind::Done && r.kind != HudKind::Idle)
            .count();
        let waiting_count = self
            .rows
            .iter()
            .filter(|r| r.kind == HudKind::Input)
            .count();
        let header_title = if active_count == 1 {
            "1 agent working".to_string()
        } else if active_count > 1 {
            format!("{active_count} agents working")
        } else if !self.rows.is_empty() {
            "Recently finished".to_string()
        } else {
            "No active agents".to_string()
        };

        let header = div()
            .w_full()
            .flex_shrink_0()
            .px(px(16.))
            .py(px(11.))
            .border_b_1()
            .border_color(rgba(0xFFFFFF14))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(0xF5F5F7))
                            .child(header_title),
                    )
                    .when(waiting_count > 0, |d| {
                        d.child(
                            div()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(COLOR_INPUT_TEXT))
                                .child(format!("· {waiting_count} waiting on you")),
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
                            .px(px(8.))
                            .py(px(3.))
                            .rounded(px(7.))
                            .bg(rgba(0xFFFFFF0D))
                            .hover(|s| s.bg(rgba(0xFFFFFF1C)).text_color(rgb(0xFFFFFF)))
                            .cursor_pointer()
                            .text_size(px(11.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(0xD1D1D6))
                            .child("Open Discodex")
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|view, _, _, cx| {
                                    cx.stop_propagation();
                                    let _ = show_workbench();
                                    view.begin_exit(cx);
                                }),
                            ),
                    )
                    .child(
                        div()
                            .id("hud-collapse")
                            .size(px(26.))
                            .rounded(px(8.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .hover(|s| s.bg(rgba(0xFFFFFF16)).text_color(rgb(0xFFFFFF)))
                            .cursor_pointer()
                            .font_family(FONT_ICON)
                            .text_size(px(10.))
                            .text_color(rgb(0x8E8E93))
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

        let body = if self.rows.is_empty() {
            let spend = self
                .today_cost_usd
                .filter(|c| *c > 0.0)
                .map(|c| format!("Today's spend: ${c:.2}"))
                .unwrap_or_else(|| "Watching all 23 local AI harnesses".to_string());
            div()
                .w_full()
                .px(px(16.))
                .py(px(18.))
                .flex()
                .items_center()
                .gap(px(12.))
                .child(
                    img(self.assets.brand.clone())
                        .size(px(36.))
                        .rounded(px(9.))
                        .object_fit(ObjectFit::Contain),
                )
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap(px(3.))
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(0xFFFFFF))
                                .child("All quiet"),
                        )
                        .child(
                            div()
                                .font_family(FONT_MONO)
                                .text_size(px(11.))
                                .text_color(rgb(0x8E8E93))
                                .child(spend),
                        ),
                )
                .into_any_element()
        } else {
            let mut rows_col = div().w_full().flex_shrink_0().flex().flex_col();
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
            .child(body)
    }

    fn render_agent_row(
        &self,
        idx: usize,
        row: &HudAgentRow,
        t_secs: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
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

        let main_line = div()
            .w_full()
            .flex()
            .items_center()
            .gap(px(12.))
            .child(match icon {
                Some(src) => img(src)
                    .size(px(40.))
                    .flex_shrink_0()
                    .rounded(px(10.))
                    .object_fit(ObjectFit::Contain)
                    .into_any_element(),
                None => div()
                    .size(px(40.))
                    .flex_shrink_0()
                    .rounded(px(10.))
                    .bg(rgb(0x000000))
                    .border_1()
                    .border_color(rgba(0xFFFFFF18))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(0xE5E5EA))
                    .child(fallback_letter)
                    .into_any_element(),
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(7.))
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(0xFFFFFF))
                                    .truncate()
                                    .child(row.project.clone()),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(row.kind.text_accent()))
                                    .child(row.kind.status_label()),
                            ),
                    )
                    .child(
                        div()
                            .font_family(FONT_MONO)
                            .text_size(px(11.))
                            .text_color(rgb(0x8E8E93))
                            .truncate()
                            .child(row.subline.clone()),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .items_end()
                    .gap(px(4.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(render_state_indicator(row.kind, t_secs))
                            .child(
                                div()
                                    .font_family(FONT_MONO)
                                    .text_size(px(11.5))
                                    .text_color(rgb(0xD1D1D6))
                                    .child(format_duration_short(row.elapsed_ms)),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(rgb(0x6E6E73))
                            .child(row.provider_name.clone()),
                    ),
            );

        let steps_block = step_summary.map(|summary| {
            let ratio = if summary.total > 0 {
                summary.done as f32 / summary.total as f32
            } else {
                0.0
            };
            let chevron = if steps_open { "\u{E70D}" } else { "\u{E76C}" };

            let mut block = div()
                .ml(px(52.))
                .mt(px(7.))
                .flex()
                .flex_col()
                .items_start()
                .gap(px(6.))
                .child(
                    div()
                        .id(("hud-steps-toggle", idx))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .px(px(7.))
                        .py(px(3.))
                        .rounded(px(7.))
                        .bg(rgba(if steps_open { 0xFFFFFF12 } else { 0xFFFFFF08 }))
                        .hover(|s| s.bg(rgba(0xFFFFFF18)))
                        .cursor_pointer()
                        .child(render_step_progress_ring(
                            ratio,
                            summary.done == summary.total,
                        ))
                        .child(
                            div()
                                .text_size(px(11.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(0xE5E5EA))
                                .child(summary.count_label()),
                        )
                        .child(
                            div()
                                .font_family(FONT_ICON)
                                .text_size(px(8.5))
                                .text_color(rgb(0x8E8E93))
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
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(12.))
                    .bg(rgb(0x08080A))
                    .border_1()
                    .border_color(rgba(0xFFFFFF16))
                    .flex()
                    .flex_col()
                    .gap(px(5.));

                for step in row.steps.iter().take(12) {
                    list = list.child(render_step_item(step));
                }
                block = block.child(list);
            }

            block
        });

        div()
            .w_full()
            .px(px(16.))
            .py(px(12.))
            .when(idx > 0, |d| d.border_t_1().border_color(rgba(0xFFFFFF10)))
            .flex()
            .flex_col()
            .child(main_line)
            .when_some(steps_block, |d, block| d.child(block))
    }
}

impl Render for HudView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t_secs = self.opened_at.elapsed().as_secs_f32();
        let w = self.island_w.value.clamp(190.0, HUD_EXPANDED_W);
        let h = self.island_h.value.clamp(HUD_COMPACT_H, HUD_MAX_EXPANDED_H);
        let y = self.slide_y.value;
        let show_expanded = self.mode == HudMode::Expanded || h > HUD_COMPACT_H + 22.0;
        let radius = if show_expanded { 22.0 } else { 20.0 };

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
            .bg(rgb(0x000000))
            .border_1()
            .border_color(rgba(if show_expanded {
                0xFFFFFF18
            } else {
                0xFFFFFF1F
            }))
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
                    view.begin_exit(cx);
                }
            }))
            .size_full()
            .font_family(FONT_UI)
            .bg(rgba(0x00000000))
            .flex()
            .flex_col()
            .items_center()
            .child(island)
    }
}

fn render_step_item(step: &StepItem) -> impl IntoElement {
    let (badge, text_color, weight) = match step.status {
        StepStatus::Done => (
            div()
                .size(px(14.))
                .flex_shrink_0()
                .rounded(px(99.))
                .border_1()
                .border_color(rgba(with_alpha(COLOR_RUN, 0xCC)))
                .bg(rgba(with_alpha(COLOR_RUN, 0x1E)))
                .flex()
                .items_center()
                .justify_center()
                .font_family(FONT_ICON)
                .text_size(px(8.))
                .text_color(rgb(COLOR_RUN))
                .child("\u{E73E}")
                .into_any_element(),
            0x98989D,
            FontWeight::NORMAL,
        ),
        StepStatus::InProgress => (
            div()
                .size(px(14.))
                .flex_shrink_0()
                .rounded(px(99.))
                .border_1()
                .border_color(rgb(COLOR_RUN))
                .flex()
                .items_center()
                .justify_center()
                .child(div().size(px(5.)).rounded(px(99.)).bg(rgb(COLOR_RUN)))
                .into_any_element(),
            0xFFFFFF,
            FontWeight::MEDIUM,
        ),
        StepStatus::Pending => (
            div()
                .size(px(14.))
                .flex_shrink_0()
                .rounded(px(99.))
                .border_1()
                .border_color(rgba(0xFFFFFF44))
                .into_any_element(),
            0xA1A1AA,
            FontWeight::NORMAL,
        ),
        StepStatus::Skipped => (
            div()
                .size(px(14.))
                .flex_shrink_0()
                .rounded(px(99.))
                .border_1()
                .border_color(rgba(0xFFFFFF2A))
                .flex()
                .items_center()
                .justify_center()
                .child(div().w(px(6.)).h(px(1.)).bg(rgb(0x6E6E73)))
                .into_any_element(),
            0x6E6E73,
            FontWeight::NORMAL,
        ),
        StepStatus::Failed => (
            div()
                .size(px(14.))
                .flex_shrink_0()
                .rounded(px(99.))
                .border_1()
                .border_color(rgb(0xF87171))
                .flex()
                .items_center()
                .justify_center()
                .child(div().size(px(5.)).rounded(px(99.)).bg(rgb(0xF87171)))
                .into_any_element(),
            0xFCA5A5,
            FontWeight::MEDIUM,
        ),
    };

    div()
        .w_full()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(badge)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(11.5))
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
            // Track ring + smooth emerald comet arc.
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
            // Warm amber breathing outer ring + calm center dot.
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
            // Sky-blue outward attention ping + crisp inner ring + center dot.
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
            // Emerald completion ring + crisp checkmark.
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

    if rows.is_empty() || peek {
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
        HudKind::Idle => 4,
    });
    rows
}

fn estimate_compact_width(rows: &[HudAgentRow], today_cost_usd: Option<f64>) -> f32 {
    if let Some(primary) = rows.first() {
        let proj_chars = primary.project.chars().count().min(18) as f32;
        let status_chars = primary.kind.status_label().chars().count() as f32;
        let step_extra = if primary.steps.is_empty() { 0.0 } else { 36.0 };
        let dots_extra = rows.len().saturating_sub(1).min(4) as f32 * 10.0
            + if rows.len() > 1 { 8.0 } else { 0.0 };
        (110.0 + proj_chars * 7.2 + status_chars * 6.4 + step_extra + dots_extra)
            .clamp(224.0, HUD_EXPANDED_W)
    } else if today_cost_usd.is_some_and(|c| c > 0.0) {
        244.0
    } else {
        196.0
    }
}

fn estimate_expanded_height(rows: &[HudAgentRow], expanded_steps: &BTreeSet<String>) -> f32 {
    let header_h = 46.0;
    if rows.is_empty() {
        return header_h + 78.0;
    }
    let mut body_h = 0.0;
    for row in rows.iter().take(HUD_MAX_VISIBLE_AGENTS) {
        body_h += 68.0;
        if !row.steps.is_empty() {
            body_h += 30.0;
            if expanded_steps.contains(&row.id) {
                let visible_steps = row.steps.len().min(12) as f32;
                body_h += 24.0 + visible_steps * 22.0;
            }
        }
    }
    (header_h + body_h + 8.0).clamp(124.0, HUD_MAX_EXPANDED_H)
}

fn load_today_cost_usd() -> Option<f64> {
    let config_path = crate::config::AppConfig::path().ok()?;
    let (rates_path, cache_path) = usage_cache::paths_from_config(&config_path);
    let scope_key = crate::usage::usage_scope_key(&crate::provider::session_sources(), &rates_path);
    let cached = usage_cache::load_cache(&cache_path, &scope_key)?;
    let today = usage_cache::current_local_date();
    let cost = cached
        .bundle
        .week
        .daily
        .iter()
        .find(|d| d.date == today)
        .and_then(|d| d.estimated_cost_usd)
        .or_else(|| {
            let sum: f64 = cached
                .bundle
                .last_24h
                .rows
                .iter()
                .filter_map(|r| r.estimated_cost_usd)
                .sum();
            (sum > 0.0).then_some(sum)
        })?;
    (cost.is_finite() && cost > 0.0).then_some(cost)
}

#[cfg(test)]
mod tests {
    use super::*;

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
            vec![HudKind::Input, HudKind::Done, HudKind::Run, HudKind::Plan]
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
        };
        let rows = build_hud_rows(&snap, 10_000, false);
        let collapsed_h = estimate_expanded_height(&rows, &BTreeSet::new());
        let mut expanded = BTreeSet::new();
        expanded.insert("run-1".to_string());
        let open_h = estimate_expanded_height(&rows, &expanded);
        assert!(open_h > collapsed_h + 40.0);
    }
}
