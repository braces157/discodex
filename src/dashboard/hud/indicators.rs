use super::{COLOR_INPUT, COLOR_PLAN, COLOR_RUN, COLOR_WAITING, HudKind};
use crate::dashboard::theme::with_alpha;
use gpui::{
    Bounds, IntoElement, PathBuilder, Pixels, Point, Window, canvas, div, point, prelude::*, px,
    rgb, rgba,
};
use std::{
    f32::consts::{FRAC_PI_2, TAU},
    ops::Range,
};

pub(super) fn render_step_progress_ring(ratio: f32, all_done: bool) -> impl IntoElement {
    div().size(px(12.)).flex_shrink_0().child(
        canvas(
            move |bounds, _, _| bounds,
            move |_, bounds, window, _| {
                let cx = f32::from(bounds.origin.x) + f32::from(bounds.size.width) * 0.5;
                let cy = f32::from(bounds.origin.y) + f32::from(bounds.size.height) * 0.5;
                paint_ring(point(cx, cy), 3.6..5.1, 0.0..TAU, rgba(0xFFFFFF38), window);
                let sweep = (ratio.clamp(0.0, 1.0) * TAU).max(if ratio > 0.0 { 0.25 } else { 0.0 });
                if sweep > 0.0 {
                    let color = if all_done { COLOR_RUN } else { 0xFFFFFF };
                    paint_ring(
                        point(cx, cy),
                        3.6..5.1,
                        -FRAC_PI_2..-FRAC_PI_2 + sweep,
                        rgb(color),
                        window,
                    );
                }
            },
        )
        .size_full(),
    )
}

pub(super) fn render_state_indicator(kind: HudKind, t_secs: f32) -> impl IntoElement {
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
            paint_ring(point(cx, cy), 4.6..6.2, 0.0..TAU, rgba(0xFFFFFF24), window);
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
                    point(cx, cy),
                    4.6..6.2,
                    a0..a1,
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
                point(cx, cy),
                r_outer - 1.3..r_outer,
                0.0..TAU,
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
                    point(cx, cy),
                    (ping_r - 1.1).max(2.0)..ping_r,
                    0.0..TAU,
                    rgba(with_alpha(COLOR_INPUT, ping_alpha)),
                    window,
                );
            }
            paint_ring(point(cx, cy), 3.8..5.1, 0.0..TAU, rgb(COLOR_INPUT), window);
            paint_disc(cx, cy, 1.9, rgb(COLOR_INPUT), window);
        }
        HudKind::Done => {
            paint_disc(cx, cy, 6.2, rgba(with_alpha(COLOR_RUN, 0x26)), window);
            paint_ring(point(cx, cy), 4.9..6.3, 0.0..TAU, rgb(COLOR_RUN), window);
            let mut check = PathBuilder::stroke(px(1.6));
            check.move_to(point(px(cx - 2.9), px(cy + 0.2)));
            check.line_to(point(px(cx - 0.8), px(cy + 2.3)));
            check.line_to(point(px(cx + 3.1), px(cy - 2.1)));
            if let Ok(path) = check.build() {
                window.paint_path(path, rgb(COLOR_RUN));
            }
        }
        HudKind::Waiting => {
            let pulse = 0.5 + 0.5 * (t * 1.3).sin();
            let ring_alpha = (255.0 * (0.45 + 0.35 * pulse)).round() as u8;
            paint_ring(
                point(cx, cy),
                4.5..5.9,
                0.0..TAU,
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
            paint_ring(point(cx, cy), 4.5..5.8, 0.0..TAU, rgba(0xFFFFFF44), window);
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

fn paint_ring(
    center: Point<f32>,
    radii: Range<f32>,
    angles: Range<f32>,
    color: impl Into<gpui::Background>,
    window: &mut Window,
) {
    let Point { x: cx, y: cy } = center;
    let Range {
        start: r_inner,
        end: r_outer,
    } = radii;
    let Range {
        start: start_rad,
        end: end_rad,
    } = angles;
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
