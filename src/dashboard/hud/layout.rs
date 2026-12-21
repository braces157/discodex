use super::{
    HUD_BAR_H, HUD_BAR_TOP, HUD_COMPACT_H, HUD_COMPACT_WIN_H, HUD_EXPANDED_W, HUD_MAX_EXPANDED_H,
    HUD_MAX_VISIBLE_AGENTS, HUD_RESTING_WIN_H, HUD_TOP_HIDDEN_Y, HUD_TOP_REST_Y, HUD_WINDOW_W,
    HudAgentRow, HudKind, HudMode, HudMonitor, HudView,
};
use crate::dashboard::window::position_hud_window;
use gpui::Context;
use std::collections::BTreeSet;

impl HudView {
    pub(super) fn compact_target_width(&self) -> f32 {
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

    pub(super) fn sync_targets(&mut self, cx: &mut Context<Self>) {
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
    pub(super) fn ensure_window_state(
        &mut self,
        desired_h: f32,
        click_through: bool,
        cx: &mut Context<Self>,
    ) {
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
}

pub(super) fn over_resting_hud(monitor: &HudMonitor, x: i32, y: i32, width: f32) -> bool {
    if crate::hud_sensor::is_in_hot_zone(x, y, monitor.left, monitor.top, monitor.right) {
        return true;
    }
    let center = monitor.left + (monitor.right - monitor.left) / 2;
    let x = (x - center) as f32 / monitor.scale;
    let y = (y - monitor.top) as f32 / monitor.scale;
    (0.0..HUD_BAR_TOP + HUD_BAR_H).contains(&y) && x.abs() <= width / 2.0
}

pub(super) fn estimate_compact_width(rows: &[HudAgentRow], today_cost_usd: Option<f64>) -> f32 {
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

pub(super) fn estimate_expanded_height(
    rows: &[HudAgentRow],
    expanded_steps: &BTreeSet<String>,
) -> f32 {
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
