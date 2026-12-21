use gpui::{Context, FontWeight, div, prelude::*, px, rgb, rgba};

use super::{
    Action, Dashboard,
    chart_canvas::{PLOT_PAD_BOTTOM, PLOT_PAD_TOP, PlotCanvasSpec, plot_local_y},
    chart_math::{RangeSummary, ValueDelta, format_signed_pct, last_known_index},
    charts::{ChartParams, PLOT_HEIGHT, Y_AXIS_WIDTH},
    format::{ChartStyle, Metric, compact, compute_chart_avg, format_cost, format_metric_value},
    series::ChartPoint,
    theme::{
        ACCENT_AMBER, ACCENT_ERR, ACCENT_POS, BG_ELEVATED, BG_HOVER, BG_RECESSED, BG_TOOLTIP,
        BORDER_STRONG, FONT_MONO, TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY, with_alpha,
    },
};

fn format_axis_tick(metric: Metric, v: f64) -> String {
    if metric != Metric::Cost && v > 0.0 && v < 10.0 && (v - v.round()).abs() > 1e-4 {
        format!("{v:.1}")
    } else {
        format_metric_value(metric, v)
    }
}

pub fn render_y_axis_rail(metric: Metric, spec: &PlotCanvasSpec) -> gpui::Div {
    let PlotCanvasSpec {
        max_scale,
        metric_color,
        hovered_idx,
        pinned_idx,
        cursor_norm_y,
        ..
    } = *spec;
    let values = &spec.values;
    let hovered_val = hovered_idx.and_then(|i| values[i]);
    let latest_idx = last_known_index(values);
    let latest_val = latest_idx.and_then(|i| values[i]);
    let pinned_val = pinned_idx.and_then(|i| values[i]);
    let same_as_pin = hovered_idx == pinned_idx;
    let active_override_local_y = if spec.style == ChartStyle::StackedBar && max_scale > 0.0 {
        hovered_idx.or(latest_idx).and_then(|idx| {
            let value = values[idx].filter(|v| *v > 0.0)?;
            let usable_h = (PLOT_HEIGHT - PLOT_PAD_TOP - PLOT_PAD_BOTTOM).max(1.0);
            let bar_h = spec.bar_height(value, idx, values.len(), usable_h);
            Some((PLOT_HEIGHT - PLOT_PAD_BOTTOM).round() - bar_h)
        })
    } else {
        None
    };
    let active_data = hovered_val
        .map(|v| (v, true))
        .or_else(|| latest_val.map(|v| (v, false)))
        .map(|(v, is_hover)| {
            let local_y = if let Some(ov) = active_override_local_y {
                ov
            } else if is_hover {
                cursor_norm_y
                    .map(|ny| {
                        PLOT_PAD_TOP
                            + (1.0 - ny.clamp(0.0, 1.0))
                                * (PLOT_HEIGHT - PLOT_PAD_TOP - PLOT_PAD_BOTTOM)
                    })
                    .unwrap_or_else(|| plot_local_y(PLOT_HEIGHT, v, max_scale))
            } else {
                plot_local_y(PLOT_HEIGHT, v, max_scale)
            };
            let pill_top = (local_y - 9.0).clamp(0.0, PLOT_HEIGHT - 18.0);
            (v, is_hover, pill_top)
        });

    let active_pill_top = active_data.map(|(_, _, top)| top);
    let active_pill = active_data.map(|(v, is_hover, pill_top)| {
        let pill_bg = if let Some(pv) = pinned_val {
            if same_as_pin && is_hover {
                TEXT_PRIMARY
            } else if v >= pv {
                ACCENT_POS
            } else {
                ACCENT_ERR
            }
        } else {
            metric_color
        };
        div()
            .absolute()
            .left_0()
            .top(px(pill_top))
            .px(px(5.))
            .h(px(17.))
            .rounded(px(4.5))
            .bg(if is_hover {
                rgb(pill_bg)
            } else {
                rgba(with_alpha(pill_bg, 0x26))
            })
            .when(!is_hover, |d| {
                d.border_1().border_color(rgba(with_alpha(pill_bg, 0x66)))
            })
            .flex()
            .items_center()
            .font_family(FONT_MONO)
            .text_size(px(9.5))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(rgb(if is_hover { BG_RECESSED } else { pill_bg }))
            .whitespace_nowrap()
            .child(format_metric_value(metric, v))
    });

    let pin_pill = pinned_val.and_then(|pv| {
        let py = (plot_local_y(PLOT_HEIGHT, pv, max_scale) - 8.0).clamp(0.0, PLOT_HEIGHT - 16.0);
        if let Some(hy) = active_pill_top
            && (hy - py).abs() < 18.0
        {
            return None;
        }
        Some(
            div()
                .absolute()
                .left_0()
                .top(px(py))
                .px(px(4.5))
                .h(px(16.))
                .rounded(px(4.))
                .bg(rgb(BG_ELEVATED))
                .border_1()
                .border_color(rgba(BORDER_STRONG))
                .flex()
                .items_center()
                .font_family(FONT_MONO)
                .text_size(px(9.))
                .text_color(rgb(TEXT_PRIMARY))
                .whitespace_nowrap()
                .child(format_metric_value(metric, pv)),
        )
    });

    let ticks: [(f64, String, u32); 3] = [
        (
            max_scale,
            format_axis_tick(metric, max_scale),
            TEXT_SECONDARY,
        ),
        (
            max_scale * 0.5,
            format_axis_tick(metric, max_scale * 0.5),
            TEXT_SECONDARY,
        ),
        (0.0, "0".into(), TEXT_MUTED),
    ];

    div()
        .w(px(Y_AXIS_WIDTH))
        .h_full()
        .flex_none()
        .relative()
        .children(ticks.into_iter().map(|(val, label, col)| {
            let tick_top =
                (plot_local_y(PLOT_HEIGHT, val, max_scale) - 6.5).clamp(0.0, PLOT_HEIGHT - 13.0);
            div()
                .absolute()
                .left(px(3.))
                .top(px(tick_top))
                .font_family(FONT_MONO)
                .text_size(px(10.))
                .text_color(rgb(col))
                .whitespace_nowrap()
                .child(label)
        }))
        .children(pin_pill)
        .children(active_pill)
}

#[derive(Default)]
pub(super) struct ChartSummary {
    total: f64,
    pub max_raw: f64,
    known_count: usize,
    pub has_unknown: bool,
}

impl ChartSummary {
    pub fn compute(values: &[Option<f64>]) -> Self {
        let mut summary = Self::default();
        for &value in values.iter().flatten() {
            summary.total += value;
            summary.max_raw = summary.max_raw.max(value);
            summary.known_count += 1;
        }
        summary.has_unknown = summary.known_count < values.len();
        debug_assert_eq!(
            (summary.average(), summary.has_unknown),
            compute_chart_avg(values)
        );
        summary
    }

    pub fn average(&self) -> Option<f64> {
        (self.known_count > 0).then(|| self.total / self.known_count as f64)
    }
}

pub(super) struct EditorialHeaderModel {
    label: String,
    value: String,
    color: u32,
    delta_badge: Option<(String, u32)>,
    clear_action: Option<(&'static str, Action)>,
    subline: String,
    context: String,
}

fn delta_color(delta: ValueDelta) -> u32 {
    if delta.is_positive() {
        ACCENT_POS
    } else if delta.is_negative() {
        ACCENT_ERR
    } else {
        TEXT_SECONDARY
    }
}

fn delta_badge(delta: ValueDelta, suffix: &str) -> Option<(String, u32)> {
    let pct = format_signed_pct(delta.pct?);
    Some((format!("{pct}{suffix}"), delta_color(delta)))
}

fn call_count(calls: u64) -> String {
    let unit = if calls == 1 { "call" } else { "calls" };
    format!("{} {unit}", compact(calls))
}

fn marked_value(metric: Metric, value: f64, partial: bool) -> String {
    let mut text = format_metric_value(metric, value);
    if partial {
        text.push('*');
    }
    text
}

fn point_value(metric: Metric, value: Option<f64>, point: &ChartPoint) -> String {
    value
        .map(|v| marked_value(metric, v, metric == Metric::Cost && point.cost_partial))
        .unwrap_or_else(|| "Unknown".into())
}

impl EditorialHeaderModel {
    pub fn build(params: &ChartParams<'_>, spec: &PlotCanvasSpec, summary: &ChartSummary) -> Self {
        if let Some((a, b)) = spec.selected_range {
            Self::range(params, spec, a, b)
        } else if let Some(pin) = spec.pinned_idx {
            Self::pinned(params, spec, pin)
        } else if let Some(hover) = spec.hovered_idx {
            Self::hover(
                params.metric,
                &params.points[hover],
                spec.values[hover],
                summary.average(),
            )
        } else {
            Self::period(params, summary)
        }
    }

    fn range(params: &ChartParams<'_>, spec: &PlotCanvasSpec, a: usize, b: usize) -> Self {
        let points = params.points;
        let costs: Vec<_> = points.iter().map(|p| p.cost).collect();
        let calls: Vec<_> = points.iter().map(|p| p.requests).collect();
        let r = RangeSummary::compute(&spec.values, &costs, &calls, a, b)
            .expect("a selected range has two valid endpoints");
        let unit = if params.is_hourly { "h" } else { "d" };
        let partial_cost = points[r.start..=r.end].iter().any(|p| p.cost_partial);
        let partial = r.known_count < r.count || (params.metric == Metric::Cost && partial_cost);
        let cost = format_cost((r.cost_usd, partial_cost));
        let avg = r
            .avg
            .map(|v| marked_value(params.metric, v, partial))
            .unwrap_or_else(|| "—".into());
        Self {
            label: format!(
                "SELECTED RANGE · {} → {} ({}{})",
                points[r.start].label, points[r.end].label, r.count, unit
            ),
            value: if r.known_count == 0 {
                "Unknown".into()
            } else {
                marked_value(params.metric, r.total, partial)
            },
            color: if r.known_count == 0 {
                ACCENT_AMBER
            } else {
                spec.metric_color
            },
            delta_badge: r.delta.and_then(|delta| delta_badge(delta, "")),
            clear_action: Some(("× Clear range", Action::ClearChartSelection)),
            subline: format!("Avg {avg} · {cost}"),
            context: call_count(r.calls),
        }
    }

    fn pinned(params: &ChartParams<'_>, spec: &PlotCanvasSpec, pin: usize) -> Self {
        let baseline = &params.points[pin];
        let pin_value = spec.values[pin].expect("only known values can be pinned");
        let target = spec
            .hovered_idx
            .or_else(|| last_known_index(&spec.values))
            .unwrap_or(pin);
        let point = &params.points[target];
        let value = spec.values[target];
        let delta = value
            .filter(|_| target != pin)
            .map(|v| ValueDelta::between(v, pin_value));
        let target_text = || {
            value
                .map(|v| format_metric_value(params.metric, v))
                .unwrap_or_else(|| "Unknown".into())
        };
        let (text, color) = match delta {
            Some(d) => {
                let sign = if d.diff > 0.0 {
                    "+"
                } else if d.diff < 0.0 {
                    "-"
                } else {
                    ""
                };
                (
                    format!("{sign}{}", format_metric_value(params.metric, d.diff.abs())),
                    delta_color(d),
                )
            }
            None if value.is_none() => ("Unknown".into(), ACCENT_AMBER),
            None => (target_text(), TEXT_PRIMARY),
        };
        Self {
            label: if target == pin {
                format!("BASELINE PINNED · {}", baseline.hover_title.to_uppercase())
            } else {
                format!(
                    "SINCE {} → {}",
                    baseline.label.to_uppercase(),
                    point.label.to_uppercase()
                )
            },
            value: text,
            color,
            delta_badge: delta.and_then(|d| delta_badge(d, "")),
            clear_action: Some(("× Unpin", Action::PinBaseline(None))),
            subline: if target == pin {
                "Move across the plot to measure delta vs baseline".into()
            } else {
                format!(
                    "{} → {}",
                    format_metric_value(params.metric, pin_value),
                    target_text()
                )
            },
            context: call_count(point.requests),
        }
    }

    fn hover(metric: Metric, pt: &ChartPoint, value: Option<f64>, average: Option<f64>) -> Self {
        let delta = value
            .zip(average.filter(|avg| *avg > 0.0))
            .map(|(v, avg)| ValueDelta::between(v, avg));
        let cache_pct = if pt.input > 0 {
            (pt.cached_read as f64 / pt.input as f64 * 100.0).round() as u64
        } else {
            0
        };
        let cost = format_cost((pt.cost, pt.cost_partial));
        Self {
            label: pt.hover_title.to_uppercase(),
            value: point_value(metric, value, pt),
            color: TEXT_PRIMARY,
            delta_badge: delta.and_then(|d| delta_badge(d, " vs avg")),
            clear_action: None,
            subline: format!(
                "Fresh {} · Cache {} · Out {}",
                compact(pt.fresh_input),
                compact(pt.cached_read),
                compact(pt.output)
            ),
            context: format!(
                "{cost} · {} calls · {cache_pct}% cached",
                compact(pt.requests)
            ),
        }
    }

    fn period(params: &ChartParams<'_>, summary: &ChartSummary) -> Self {
        let metric = params.metric;
        let partial = summary.has_unknown
            || (metric == Metric::Cost && params.points.iter().any(|p| p.cost_partial));
        let title = match metric {
            Metric::Tokens => "TOKENS",
            Metric::Cost => "EST. COST",
            Metric::Calls => "API CALLS",
        };
        Self {
            label: if params.is_hourly {
                format!("{title} · LAST 24 HOURS")
            } else {
                format!("TOTAL {title}")
            },
            value: if summary.known_count == 0 {
                "—".into()
            } else {
                marked_value(metric, summary.total, partial)
            },
            color: TEXT_PRIMARY,
            delta_badge: None,
            clear_action: None,
            subline: match summary.average() {
                Some(avg) if summary.max_raw > 0.0 => format!(
                    "Peak {} · Avg {}",
                    format_metric_value(metric, summary.max_raw),
                    marked_value(metric, avg, partial),
                ),
                None if summary.has_unknown => "Average unavailable".into(),
                _ => "No activity in period".into(),
            },
            context: "Hover to inspect · Drag to compare".into(),
        }
    }
}

pub(super) fn render_editorial_header(
    model: EditorialHeaderModel,
    cx: &mut Context<Dashboard>,
) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap(px(3.))
        .min_w_0()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(6.))
                .min_w_0()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_family(FONT_MONO)
                        .text_size(px(9.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(TEXT_MUTED))
                        .child(model.label),
                )
                .when_some(model.clear_action, |row, (label, act)| {
                    row.child(
                        div()
                            .id("clear-chart-mode")
                            .flex_none()
                            .px(px(6.))
                            .py(px(1.5))
                            .rounded(px(4.5))
                            .cursor_pointer()
                            .bg(rgb(BG_ELEVATED))
                            .border_1()
                            .border_color(rgba(BORDER_STRONG))
                            .font_family(FONT_MONO)
                            .text_size(px(9.5))
                            .text_color(rgb(TEXT_PRIMARY))
                            .hover(|s| s.bg(rgba(BG_HOVER)))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.act(act.clone(), cx);
                            }))
                            .child(label),
                    )
                }),
        )
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .min_w_0()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(7.))
                        .flex_none()
                        .child(
                            div()
                                .font_family(FONT_MONO)
                                .text_size(px(22.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(model.color))
                                .whitespace_nowrap()
                                .child(model.value),
                        )
                        .when_some(model.delta_badge, |row, (text, col)| {
                            row.child(
                                div()
                                    .px(px(6.))
                                    .py(px(2.))
                                    .rounded(px(5.))
                                    .bg(rgba(with_alpha(col, 0x22)))
                                    .border_1()
                                    .border_color(rgba(with_alpha(col, 0x4E)))
                                    .font_family(FONT_MONO)
                                    .text_size(px(9.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(col))
                                    .whitespace_nowrap()
                                    .child(text),
                            )
                        }),
                )
                .child(
                    div().flex_1().min_w_0().flex().justify_end().child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_family(FONT_MONO)
                            .text_size(px(9.5))
                            .text_color(rgb(TEXT_SECONDARY))
                            .child(model.context),
                    ),
                ),
        )
        .child(
            div()
                .min_w_0()
                .font_family(FONT_MONO)
                .text_size(px(10.))
                .text_color(rgb(TEXT_MUTED))
                .truncate()
                .child(model.subline),
        )
}

pub fn render_crosshair_pill(
    pt: &ChartPoint,
    value: Option<f64>,
    metric: Metric,
    cursor_norm_x: f32,
    _metric_color: u32,
) -> gpui::Div {
    let val_str = point_value(metric, value, pt);
    let place_on_left = cursor_norm_x > 0.55;
    div()
        .absolute()
        .top(px(7.))
        .when(place_on_left, |d| d.left(px(8.)))
        .when(!place_on_left, |d| d.right(px(8.)))
        .px(px(8.))
        .py(px(3.))
        .rounded(px(5.5))
        .bg(rgba((BG_TOOLTIP << 8) | 0xEE))
        .border_1()
        .border_color(rgba(BORDER_STRONG))
        .flex()
        .items_center()
        .gap(px(6.))
        .child(
            div()
                .font_family(FONT_MONO)
                .text_size(px(10.))
                .text_color(rgb(TEXT_SECONDARY))
                .whitespace_nowrap()
                .child(pt.label.clone()),
        )
        .child(
            div()
                .font_family(FONT_MONO)
                .text_size(px(10.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(TEXT_PRIMARY))
                .whitespace_nowrap()
                .child(val_str),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dashboard::{charts::prepare_chart, format::StackBreakdown};

    fn point(label: &str, cost: Option<f64>) -> ChartPoint {
        ChartPoint {
            label: label.into(),
            hover_title: format!("{label} details"),
            input: 0,
            cached_read: 0,
            fresh_input: 0,
            output: 0,
            cost,
            cost_partial: false,
            requests: 1,
            by_provider: Vec::new(),
            is_incomplete: false,
        }
    }

    fn chart(points: &[ChartPoint]) -> ChartParams<'_> {
        ChartParams {
            points,
            accent: 0,
            truncated: false,
            is_hourly: false,
            metric: Metric::Cost,
            chart_style: ChartStyle::AreaLine,
            stack_by: StackBreakdown::TokenMix,
            provider_filter: None,
            provider_count: 1,
            hovered_idx: None,
            pinned_idx: None,
            selected_range: None,
            cursor_norm_x: None,
            cursor_norm_y: None,
            reveal_t: 1.0,
            plot_bounds: Default::default(),
        }
    }

    fn header(params: &ChartParams<'_>) -> EditorialHeaderModel {
        let (spec, summary) = prepare_chart(params);
        EditorialHeaderModel::build(params, &spec, &summary)
    }

    #[test]
    fn all_unknown_has_no_total_or_average() {
        let points = [point("Mon", None), point("Tue", None)];
        let model = header(&chart(&points));
        assert_eq!(model.value, "—");
        assert_eq!(model.subline, "Average unavailable");
    }

    #[test]
    fn known_zero_counts_towards_the_average() {
        let points = [
            point("Mon", Some(0.0)),
            point("Tue", None),
            point("Wed", Some(4.0)),
        ];
        let zero = header(&chart(&points[..1]));
        assert_eq!(zero.value, "$0.00");
        assert_eq!(zero.subline, "No activity in period");
        let mixed = header(&chart(&points));
        assert_eq!(mixed.value, "$4.00*");
        assert_eq!(mixed.subline, "Peak $4.00 · Avg $2.00*");
    }

    #[test]
    fn partial_cost_marks_known_amounts_without_a_missing_record() {
        let mut points = [point("Mon", Some(3.0)), point("Tue", Some(1.0))];
        points[0].cost_partial = true;
        let mut params = chart(&points);
        let (spec, summary) = prepare_chart(&params);
        assert!(!summary.has_unknown);
        let period = EditorialHeaderModel::build(&params, &spec, &summary);
        assert_eq!(period.value, "$4.00*");
        assert_eq!(period.subline, "Peak $3.00 · Avg $2.00*");
        params.hovered_idx = Some(0);
        let hover = header(&params);
        assert_eq!(hover.value, "$3.00*");
        assert_eq!(hover.context, "$3.00* · 1 calls · 0% cached");
        assert_eq!(
            hover.delta_badge,
            Some(("+50.0% vs avg".into(), ACCENT_POS))
        );
        params.metric = Metric::Calls;
        assert_eq!(header(&params).value, "1");
    }

    #[test]
    fn zero_baseline_shows_absolute_change_without_a_percentage() {
        let points = [point("Mon", Some(0.0)), point("Tue", Some(2.0))];
        let mut params = chart(&points);
        params.pinned_idx = Some(0);
        let model = header(&params);
        assert_eq!(model.value, "+$2.00");
        assert_eq!(model.color, ACCENT_POS);
        assert!(model.delta_badge.is_none());
    }

    #[test]
    fn pin_uses_hover_as_target_and_range_takes_precedence_over_both() {
        let points = [
            point("Mon", Some(4.0)),
            point("Tue", Some(2.0)),
            point("Wed", Some(8.0)),
        ];
        let mut params = chart(&points);
        params.pinned_idx = Some(0);
        params.hovered_idx = Some(1);
        let pin = header(&params);
        assert_eq!(pin.label, "SINCE MON → TUE");
        assert_eq!(pin.value, "-$2.00");
        assert_eq!(pin.color, ACCENT_ERR);
        assert_eq!(pin.delta_badge, Some(("-50.0%".into(), ACCENT_ERR)));
        assert_eq!(pin.context, "1 call");
        assert!(matches!(
            pin.clear_action,
            Some(("× Unpin", Action::PinBaseline(None)))
        ));

        params.selected_range = Some((2, 0));
        let range = header(&params);
        assert_eq!(range.label, "SELECTED RANGE · Mon → Wed (3d)");
        assert_eq!(range.value, "$14.00");
        assert_eq!(range.delta_badge, Some(("+100%".into(), ACCENT_POS)));
        assert!(matches!(
            range.clear_action,
            Some(("× Clear range", Action::ClearChartSelection))
        ));
    }
}
