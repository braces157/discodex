use super::{
    COLOR_INPUT_TEXT, HUD_AUTO_PEEK_MS, HUD_BAR_H, HUD_BAR_HOVER_W, HUD_BAR_TOP, HUD_BAR_W, HUD_BG,
    HUD_COMPACT_H, HUD_COMPACT_WIN_H, HUD_EXPANDED_W, HUD_MAX_EXPANDED_H, HUD_MAX_VISIBLE_AGENTS,
    HUD_PILL_BG, HUD_TEXT_PRIMARY, HUD_TEXT_SECONDARY, HUD_TOP_HIDDEN_Y, HUD_TOP_REST_Y, HudKind,
    HudMode, HudView, indicators::render_state_indicator,
};
use crate::dashboard::{
    chart_math::SpringState,
    theme::{FONT_UI, with_alpha},
};
use crate::{events::StepSummary, hud_pet::Animation, live_agents::format_duration_short};
use gpui::{
    AnyElement, Context, FontWeight, IntoElement, KeyDownEvent, MouseButton, ObjectFit, Render,
    Window, canvas, div, img, prelude::*, px, rgb, rgba,
};
use std::time::Instant;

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

fn step_px(spring: &mut SpringState, dt: f32, omega: f32, zeta: f32) -> bool {
    let moving = spring.step(dt, omega, zeta);
    if moving && (spring.value - spring.target).abs() < 0.25 && spring.velocity.abs() < 1.5 {
        spring.value = spring.target;
        spring.velocity = 0.0;
        return false;
    }
    moving
}

impl HudView {
    pub(super) fn current_pet_frame(&self) -> usize {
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

    pub(super) fn render_pet(&self, height: f32) -> Option<AnyElement> {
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
}
