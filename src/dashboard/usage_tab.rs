//! Usage: how much, by whom, on what, and when.
use gpui::{
    AnyElement, FontWeight, IntoElement, Window, canvas, div, fill, linear_color_stop,
    linear_gradient, prelude::*, px, relative, rgb, rgba,
};

use super::{
    Dashboard,
    format::{amount, compact, count_of, dollars, format_relative_time, model_name, work_time},
    model::{
        Bucket, History, Metric, ModelRow, UsageView, WEEKDAYS, block_unit, clock_hour,
        share_blocks,
    },
    pixels::{Sheet, digits, digits_width},
    projects_tab::{count_or_unknown, facts},
    spring::ease_out_quart,
    theme::{provider_display, with_alpha},
    ui::{
        BODY, Cx, HOVER, INK, INK2, INK3, LINE, OneLine, RAISED, SMALL, WARN, button, chevron,
        figure, heading, logo, note, press, section, segments, swatch, text_button,
    },
};
use crate::{config::SubscriptionPlan, hud_pet::Animation, usage::UsagePeriod};

const PLOT_HEIGHT: f32 = 240.;
const PLOT_TOP: f32 = 58.;
const PLOT_RIGHT: f32 = 70.;
const GROW_SECONDS: f32 = 0.42;

const PLAN_PRESETS: [(&str, &str, f64); 4] = [
    ("Codex Pro", "codex", 200.),
    ("Claude Max", "claude-code", 200.),
    ("Antigravity Ultra", "antigravity", 250.),
    ("Copilot Pro", "copilot-cli", 10.),
];

/// Compares an amount with what is normal, in words.
fn against_usual(value: f64, usual: f64, span: &str) -> String {
    if usual <= 0. {
        return String::new();
    }
    let ratio = value / usual;
    if ratio >= 1.5 {
        format!("{ratio:.1}× your usual {span}")
    } else if (ratio - 1.).abs() < 0.06 {
        format!("About your usual {span}")
    } else {
        let side = if ratio > 1. { "above" } else { "below" };
        format!("{:.0}% {side} your usual {span}", (ratio - 1.).abs() * 100.)
    }
}

fn joined(parts: [String; 2]) -> String {
    parts
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

fn period_name(view: &UsageView, period: UsagePeriod) -> String {
    match period {
        UsagePeriod::Last24h => "Last 24 hours".into(),
        UsagePeriod::Week => "Last 7 days".into(),
        UsagePeriod::Month => "Last 30 days".into(),
        UsagePeriod::All => match view.first_day {
            Some(day) => format!("Since {}", day.format("%b %-d, %Y")),
            None => "All time".into(),
        },
    }
}

/// How the whole period compares, and where it is heading.
fn period_comparison(view: &UsageView, period: UsagePeriod, metric: Metric) -> String {
    let total = view.total.get(metric);
    let usual = view.usual_day.get(metric);
    let monthly = |per_day: f64| {
        let month = amount(metric, per_day * 30., 0);
        format!("on pace for {month} a month")
    };
    match period {
        UsagePeriod::Last24h => joined([against_usual(total, usual, "day"), monthly(total)]),
        UsagePeriod::Week => joined([
            against_usual(total, usual * 7., "week"),
            monthly(view.week_day.get(metric)),
        ]),
        UsagePeriod::Month => format!(
            "About {} a day · {} a day this week",
            amount(metric, usual, 0),
            amount(metric, view.week_day.get(metric), 0)
        ),
        UsagePeriod::All => format!(
            "{} over {}",
            count_of(
                view.projects
                    .iter()
                    .map(|project| project.sessions.len())
                    .sum(),
                "session",
                "sessions"
            ),
            count_of(view.projects.len(), "project", "projects")
        ),
    }
}

fn bucket_comparison(
    view: &UsageView,
    period: UsagePeriod,
    metric: Metric,
    index: usize,
) -> String {
    let value = view.buckets[index].total.get(metric);
    let total = view.total.get(metric);
    let share = |of: &str| {
        let percent = if total > 0. { value / total * 100. } else { 0. };
        format!("{percent:.0}% of {of}")
    };
    match period {
        UsagePeriod::Last24h => share("the last 24 hours"),
        UsagePeriod::All => share("everything so far"),
        _ if index + 1 == view.buckets.len() => "The day isn't over yet".into(),
        _ => against_usual(value, view.usual_day.get(metric), "day"),
    }
}

/// Block layout of the skyline for one period and width.
struct Skyline {
    pitch: f32,
    slot: f32,
    width: usize,
    unit: f64,
}

impl Skyline {
    fn new(view: &UsageView, period: UsagePeriod, metric: Metric, room: f32) -> Self {
        let pitch = if period == UsagePeriod::Month {
            10.
        } else {
            12.
        };
        let count = view.buckets.len().max(1);
        let slot = (room - PLOT_RIGHT) / count as f32;
        let most = if count <= 7 { 6 } else { 4 };
        let width = (((slot - 2.) / pitch).floor() as usize).clamp(1, most);
        let rows = ((PLOT_HEIGHT - 2.) / pitch) as usize;
        let highest = view
            .buckets
            .iter()
            .map(|bucket| bucket.total.get(metric))
            .fold(0., f64::max);
        Self {
            pitch,
            slot,
            width,
            unit: block_unit(highest, width, rows),
        }
    }

    fn blocks(&self, value: f64) -> usize {
        (value / self.unit).round().max(0.) as usize
    }

    fn height(&self, value: f64) -> f32 {
        self.blocks(value).div_ceil(self.width) as f32 * self.pitch
    }
}

fn spark(values: &[f64], hot: usize, accent: u32) -> impl IntoElement {
    let highest = values.iter().copied().fold(0., f64::max);
    let pitch = (118. / values.len().max(1) as f32).floor().clamp(3.8, 15.);
    let mut sheet = Sheet::default();
    for (index, value) in values.iter().enumerate() {
        if *value <= 0. {
            continue;
        }
        let rows = ((value / highest * 7.5).round() as usize).max(1);
        let alpha = if index == hot { 0xFF } else { 0x80 };
        for row in 0..rows {
            let y = 30. - (row + 1) as f32 * 4. + 1.;
            let x = index as f32 * pitch;
            sheet.rounded(x, y, pitch - 1.5, 2.75, with_alpha(accent, alpha), 0.5);
        }
    }
    sheet.element(pitch * values.len() as f32, 30.)
}

/// Two rows of squares filled up to `share`.
fn gauge(share: f64, room: f32, color: u32) -> impl IntoElement {
    let columns = (room / 12.).floor().max(1.) as usize;
    let filled =
        ((share.clamp(0., 1.) * columns as f64).round() as usize).max(usize::from(share > 0.));
    let mut sheet = Sheet::default();
    for column in 0..columns {
        let color = if column < filled {
            with_alpha(color, 255)
        } else {
            0xFFFFFF17
        };
        for row in 0..2 {
            sheet.rounded(column as f32 * 12., row as f32 * 12., 10., 10., color, 1.5);
        }
    }
    sheet.element(columns as f32 * 12. - 2., 22.)
}

/// Two columns when there is room, otherwise one above the other.
fn half_width(room: f32) -> f32 {
    if room >= 600. {
        (room - 48.) / 2.
    } else {
        room
    }
}

fn pair(room: f32, left: gpui::Div, right: gpui::Div) -> gpui::Div {
    let half = px(half_width(room));
    section()
        .when(room >= 600., |pair| pair.flex_row().gap(px(48.)))
        .when(room < 600., |pair| pair.gap(px(26.)))
        .child(left.w(half))
        .child(right.w(half))
}

fn level(value: f64, highest: f64, steps: [u8; 5]) -> u8 {
    let step = (value / highest.max(f64::MIN_POSITIVE) * 5.).floor() as usize;
    steps[step.min(4)]
}

impl Dashboard {
    pub(super) fn period_and_metric(&self, cx: &mut Cx<'_>) -> gpui::Div {
        div()
            .flex()
            .flex_wrap()
            .justify_between()
            .gap(px(10.))
            .child(segments(
                "period",
                &[
                    (UsagePeriod::Last24h, "24h"),
                    (UsagePeriod::Week, "7 days"),
                    (UsagePeriod::Month, "30 days"),
                    (UsagePeriod::All, "All"),
                ],
                self.period,
                cx,
                Dashboard::set_period,
            ))
            .child(segments(
                "metric",
                &[(Metric::Cost, "Cost"), (Metric::Tokens, "Tokens")],
                self.metric,
                cx,
                Dashboard::set_metric,
            ))
    }

    /// Shown instead of a page until the first scan is done, or when a period is empty.
    pub(super) fn waiting_page(&self, window: &Window, cx: &mut Cx<'_>) -> AnyElement {
        let empty = self.bundle.is_some();
        let pose = if empty {
            Animation::Idle
        } else {
            Animation::Thinking
        };
        let (title, detail) = if empty {
            (
                "Nothing here yet",
                "Use a coding agent and it shows up by itself.",
            )
        } else if self.error.is_some() {
            ("Couldn't read your logs", "Try again in a moment.")
        } else {
            (
                "Reading your agents' logs",
                "The first time can take a minute.",
            )
        };
        div()
            .flex()
            .flex_col()
            .items_center()
            .py(px(70.))
            .gap(px(4.))
            .children(
                self.companion()
                    .map(|pet| self.sprite(pet, pose, 2., true, window)),
            )
            .child(figure(title).mt(px(10.)))
            .child(note(detail))
            .when(empty && self.period != UsagePeriod::All, |page| {
                page.child(
                    button("show-all", "Show all time", cx, |this, cx| {
                        this.set_period(UsagePeriod::All, cx);
                    })
                    .mt(px(14.)),
                )
            })
            .into_any_element()
    }

    pub(super) fn usage_page(
        &mut self,
        room: f32,
        window: &mut Window,
        cx: &mut Cx<'_>,
    ) -> AnyElement {
        let (Some(view), Some(history)) = (self.usage_view(room), self.history()) else {
            return self.waiting_page(window, cx);
        };
        let page = div().flex().flex_col().child(self.period_and_metric(cx));
        if view.is_empty() {
            return page.child(self.waiting_page(window, cx)).into_any_element();
        }
        let column = self
            .hovered_column
            .filter(|index| *index < view.buckets.len());
        let flow = view.flow(self.metric);
        let has_flow = flow.total > 0.;
        page.child(self.headline(&view, column, room, cx))
            .child(self.skyline_chart(&view, column, room, window, cx))
            .child(self.key_numbers(&view, column, room))
            .when(has_flow, |page| {
                page.child(self.flow_section(&flow, &view.agents, room, cx))
            })
            .child(self.savings_and_budget(&view, room, cx))
            .child(self.work_map(&history, room, cx))
            .child(self.streak_and_records(&history, room, cx))
            .child(self.details(&view, room, cx))
            .into_any_element()
    }

    fn headline(
        &self,
        view: &UsageView,
        column: Option<usize>,
        room: f32,
        cx: &mut Cx<'_>,
    ) -> impl IntoElement + use<> {
        let metric = self.metric;
        let wide = room >= 600.;
        let bucket = column.map(|index| &view.buckets[index]);
        let shown = bucket.map_or(view.total, |bucket| bucket.total).get(metric);
        let decimals = if shown >= 100. { 0 } else { 2 };
        let text = match metric {
            Metric::Cost => dollars(shown, decimals),
            Metric::Tokens => compact(shown),
        };
        let space = if wide { room - 262. } else { room };
        let unit = (space / digits_width(&text).max(1) as f32)
            .floor()
            .clamp(3., 8.);
        let title = bucket.map_or_else(
            || period_name(view, self.period),
            |bucket| bucket.title.clone(),
        );
        let comparison = column.map_or_else(
            || period_comparison(view, self.period, metric),
            |index| bucket_comparison(view, self.period, metric, index),
        );
        let missing = (metric == Metric::Cost)
            .then(|| view.unpriced.first())
            .flatten()
            .map(|model| match view.unpriced.len() - 1 {
                0 => format!("No price for {}, so this is too low.", model_name(model)),
                more => format!(
                    "No price for {} and {more} more, so this is too low.",
                    model_name(model)
                ),
            });

        let numbers = div()
            .flex_1()
            .min_w_0()
            .min_h(px(118.))
            .child(note(title))
            .child(
                div()
                    .mt(px(9.))
                    .mb(px(11.))
                    .child(digits(&text, unit, self.theme().accent)),
            )
            .child(note(comparison))
            .children(missing.map(|text| {
                div()
                    .mt(px(4.))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_x(px(4.))
                    .text_size(px(SMALL))
                    .line_height(px(18.))
                    .text_color(rgb(WARN))
                    .child(text)
                    .child(
                        text_button("add-prices", "Add prices", cx, |this, _| {
                            this.edit_prices();
                        })
                        .ml(px(-6.)),
                    )
            }));

        let mut agents = div()
            .flex_none()
            .flex()
            .flex_col()
            .when(wide, |list| list.w(px(236.)))
            .when(!wide, |list| list.w_full().mt(px(12.)));
        for (index, agent) in view.agents.list.iter().enumerate() {
            let value = bucket
                .map_or(view.by_agent[index], |bucket| bucket.by_agent[index])
                .get(metric);
            let all = view.by_agent[index];
            if all.tokens == 0 && all.cost <= 0. {
                continue;
            }
            let unpriced = metric == Metric::Cost && all.cost <= 0.;
            let share = if shown > 0. { value / shown * 100. } else { 0. };
            let pinned = self.pinned_agent == Some(index);
            let row = div()
                .id(("agent", index))
                .flex()
                .items_center()
                .gap(px(9.))
                .px(px(6.))
                .py(px(3.))
                .rounded(px(7.))
                .text_size(px(13.))
                .line_height(px(19.))
                .when(pinned, |row| row.bg(rgba(0xFFFFFF12)))
                .hover(|style| style.bg(rgba(0xFFFFFF0E)))
                .child(swatch(agent.color))
                .when(!agent.slug.is_empty(), |row| {
                    row.child(logo(&self.assets, &agent.slug, 17.))
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_baseline()
                        .gap(px(6.))
                        .child(
                            div()
                                .one_line()
                                .text_color(rgb(INK))
                                .child(agent.name.clone()),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(12.))
                                .text_color(rgb(INK3))
                                .when(!unpriced, |label| label.child(format!("{share:.0}%"))),
                        ),
                )
                .child(if unpriced {
                    div().text_color(rgb(INK3)).child("No price")
                } else {
                    div().text_color(rgb(INK)).child(amount(metric, value, 2))
                })
                .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                    this.hovered_agent = over.then_some(index);
                    cx.notify();
                }));
            agents = agents.child(press(row, cx, move |this, _| {
                this.pinned_agent = (!pinned).then_some(index);
            }));
        }
        div()
            .mt(px(20.))
            .flex()
            .when(!wide, |row| row.flex_col())
            .gap(px(if wide { 26. } else { 0. }))
            .child(numbers)
            .child(agents)
    }

    fn skyline_chart(
        &mut self,
        view: &UsageView,
        column: Option<usize>,
        room: f32,
        window: &mut Window,
        cx: &mut Cx<'_>,
    ) -> AnyElement {
        let metric = self.metric;
        let accent = self.theme().accent;
        let plan = Skyline::new(view, self.period, metric, room);
        let last = view.buckets.len().saturating_sub(1);
        let elapsed = self.grown_at.elapsed().as_secs_f32();
        let growing = self.motion() && elapsed < GROW_SECONDS + last as f32 * 0.018;
        let lit_agent = self.hovered_agent.or(self.pinned_agent);
        let block_width = plan.width as f32 * plan.pitch - 2.;

        let mut sheet = Sheet::default();
        for (index, bucket) in view.buckets.iter().enumerate() {
            let value = bucket.total.get(metric);
            let count = plan.blocks(value);
            let weights: Vec<f64> = bucket
                .by_agent
                .iter()
                .map(|part| part.get(metric))
                .collect();
            let shares = share_blocks(&weights, count);
            let grown = if growing {
                ease_out_quart((elapsed - index as f32 * 0.018) / GROW_SECONDS)
            } else {
                1.
            };
            let rows = (count.div_ceil(plan.width) as f32 * grown).ceil() as usize;
            let left = index as f32 * plan.slot + (plan.slot - block_width) / 2.;
            if count == 0 && value > 0. {
                // Less than half a block still happened, so it gets a sliver.
                let color = weights
                    .iter()
                    .enumerate()
                    .max_by(|a, b| a.1.total_cmp(b.1))
                    .map_or(INK3, |(agent, _)| view.agents.list[agent].color);
                let height = ((value / plan.unit) as f32 * plan.pitch).max(2.);
                let top = PLOT_HEIGHT - height - 2.;
                sheet.rect(left, top, plan.pitch - 2., height, with_alpha(color, 0xFF));
            }
            let dimmed = column.is_some_and(|hovered| hovered != index);
            let agents = shares
                .iter()
                .enumerate()
                .flat_map(|(agent, share)| std::iter::repeat_n(agent, *share));
            for (block, agent) in agents.enumerate().take(rows * plan.width) {
                let (row, across) = (block / plan.width, block % plan.width);
                let alpha = match lit_agent {
                    Some(lit) if lit != agent => 0x24,
                    _ if dimmed => 0x52,
                    _ => 0xFF,
                };
                sheet.rounded(
                    left + across as f32 * plan.pitch,
                    PLOT_HEIGHT - (row + 1) as f32 * plan.pitch,
                    plan.pitch - 2.,
                    plan.pitch - 2.,
                    with_alpha(view.agents.list[agent].color, alpha),
                    1.5,
                );
            }
        }
        let average = view.usual_day.get(metric);
        let average_y = (average / plan.unit / plan.width as f64) as f32 * plan.pitch;
        let show_average = matches!(self.period, UsagePeriod::Week | UsagePeriod::Month)
            && average > 0.
            && average_y < PLOT_HEIGHT;
        if show_average {
            let mut x = 0.;
            while x < room - PLOT_RIGHT {
                let y = PLOT_HEIGHT - average_y;
                sheet.rect(x, y, 6., 1.5, with_alpha(INK2, 0xFF));
                x += 10.;
            }
        }

        let hot = column.unwrap_or(last);
        let peak = view
            .buckets
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total.get(metric).total_cmp(&b.1.total.get(metric)))
            .map(|(index, _)| index);
        let mut hover_columns = Vec::new();
        for (index, bucket) in view.buckets.iter().enumerate() {
            let height = plan.height(bucket.total.get(metric));
            let labelled = (last - index).is_multiple_of(view.label_every.max(1));
            hover_columns.push(
                div()
                    .id(("column", index))
                    .absolute()
                    .top_0()
                    .left(px(index as f32 * plan.slot))
                    .w(px(plan.slot))
                    .h(px(PLOT_TOP + PLOT_HEIGHT))
                    .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                        if *over {
                            this.hovered_column = Some(index);
                        } else if this.hovered_column == Some(index) {
                            this.hovered_column = None;
                        }
                        cx.notify();
                    }))
                    .when(
                        peak == Some(index) && index != last && column.is_none(),
                        |item| {
                            item.child(centered_label(
                                PLOT_TOP + PLOT_HEIGHT - height - 21.,
                                plan.slot,
                                amount(metric, bucket.total.get(metric), 0),
                                INK2,
                            ))
                        },
                    )
                    .when(labelled, |item| {
                        let color = if column == Some(index) { INK } else { INK3 };
                        item.child(centered_label(
                            PLOT_TOP + PLOT_HEIGHT + 8.,
                            plan.slot,
                            bucket.label.clone(),
                            color,
                        ))
                    }),
            );
        }

        let pet = self.companion().map(|pet| {
            let zoom = if plan.pitch < 12. { 0.75 } else { 1. };
            let target_x = (hot as f32 + 0.5) * plan.slot;
            let target_y = plan.height(view.buckets[hot].total.get(metric));
            self.pet_x.set_target(target_x);
            self.pet_y.set_target(target_y);
            if !self.motion() || self.pet_room != room {
                self.pet_room = room;
                self.pet_x.snap_to(target_x);
                self.pet_y.snap_to(target_y);
            }
            let seconds = self.last_frame.elapsed().as_secs_f32();
            let moving_x = self.pet_x.step(seconds, 22., 0.9);
            let moving_y = self.pet_y.step(seconds, 20., 0.75);
            if moving_x || moving_y {
                window.request_animation_frame();
            }
            let art = self.sprite_size(zoom, window);
            div()
                .absolute()
                .left(px(self.pet_x.value - art.width / 2.))
                .top(px(PLOT_TOP + PLOT_HEIGHT
                    - self.pet_y.value
                    - art.standing(Animation::Idle)
                    + 1.))
                .child(self.sprite(pet, Animation::Idle, zoom, true, window))
        });
        if growing {
            window.request_animation_frame();
        }
        self.last_frame = std::time::Instant::now();

        let unit = match metric {
            Metric::Cost if plan.unit.fract() == 0. => dollars(plan.unit, 0),
            Metric::Cost => dollars(plan.unit, if plan.unit < 0.1 { 3 } else { 2 }),
            Metric::Tokens => compact(plan.unit).replace(".00", "").replace(".0", ""),
        };
        let plot = canvas(
            |_, _, _| {},
            move |bounds, (), window, _| {
                window.paint_quad(fill(
                    bounds,
                    linear_gradient(
                        0.,
                        linear_color_stop(rgba(with_alpha(accent, 0x26)), 0.),
                        linear_color_stop(rgba(with_alpha(accent, 0)), 1.),
                    ),
                ));
                sheet.paint(bounds, window);
            },
        );
        div()
            .mt(px(14.))
            .relative()
            .w(px(room))
            .h(px(PLOT_TOP + PLOT_HEIGHT + 56.))
            .child(
                plot.absolute()
                    .top(px(PLOT_TOP))
                    .left_0()
                    .w(px(room - PLOT_RIGHT))
                    .h(px(PLOT_HEIGHT)),
            )
            .child(
                div()
                    .absolute()
                    .top(px(PLOT_TOP + PLOT_HEIGHT))
                    .left_0()
                    .w(px(room - PLOT_RIGHT))
                    .h(px(1.))
                    .bg(rgba(0xFFFFFF38)),
            )
            .when(show_average, |chart| {
                chart.child(
                    div()
                        .absolute()
                        .left(px(room - PLOT_RIGHT + 12.))
                        .top(px(PLOT_TOP + PLOT_HEIGHT - average_y - 9.))
                        .text_size(px(SMALL))
                        .line_height(px(18.))
                        .text_color(rgb(INK2))
                        .whitespace_nowrap()
                        .child(format!("avg {}", amount(metric, average, 0))),
                )
            })
            .children(hover_columns)
            .children(pet)
            .child(
                div()
                    .absolute()
                    .right(px(PLOT_RIGHT))
                    .top(px(PLOT_TOP + PLOT_HEIGHT + 34.))
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .text_size(px(SMALL))
                    .line_height(px(18.))
                    .text_color(rgb(INK3))
                    .child(swatch(INK3))
                    .child(format!("1 block = {unit}")),
            )
            .into_any_element()
    }

    fn key_numbers(
        &self,
        view: &UsageView,
        column: Option<usize>,
        room: f32,
    ) -> impl IntoElement + use<> {
        let accent = self.theme().accent;
        let hot = column.unwrap_or(view.buckets.len().saturating_sub(1));
        let per_hour = |cost: f64, task_ms: u64| {
            if task_ms > 0 {
                cost / (task_ms as f64 / 3_600_000.)
            } else {
                0.
            }
        };
        let series =
            |value: fn(&Bucket) -> f64| -> Vec<f64> { view.buckets.iter().map(value).collect() };
        let bucket = column.map(|index| &view.buckets[index]);
        let tokens = bucket.map_or(view.total.tokens, |bucket| bucket.total.tokens);
        let requests = bucket.map_or(view.requests, |bucket| bucket.requests);
        let task_ms = bucket.map_or(view.task_ms, |bucket| bucket.task_ms);
        let cost = bucket.map_or(view.total.cost, |bucket| bucket.total.cost);
        let hourly = per_hour(cost, task_ms);
        let dash = || "–".to_owned();
        let tiles = [
            (
                "Tokens",
                compact(tokens as f64),
                series(|bucket| bucket.total.tokens as f64),
            ),
            (
                "Requests",
                compact(requests as f64),
                series(|bucket| bucket.requests as f64),
            ),
            (
                "Agent time",
                if task_ms > 0 {
                    work_time(task_ms)
                } else {
                    dash()
                },
                series(|bucket| bucket.task_ms as f64),
            ),
            (
                "Cost per agent hour",
                if hourly > 0. {
                    dollars(hourly, 2)
                } else {
                    dash()
                },
                view.buckets
                    .iter()
                    .map(|bucket| per_hour(bucket.total.cost, bucket.task_ms))
                    .collect(),
            ),
        ];
        let columns = if room >= 600. { 4 } else { 2 };
        let mut row = div()
            .mt(px(20.))
            .flex()
            .flex_wrap()
            .border_t_1()
            .border_b_1()
            .border_color(rgba(LINE));
        for (index, (label, value, values)) in tiles.into_iter().enumerate() {
            row = row.child(
                div()
                    .w(relative(1. / columns as f32))
                    .overflow_hidden()
                    .py(px(14.))
                    .border_color(rgba(LINE))
                    .when(index % columns > 0, |tile| tile.pl(px(16.)).border_l_1())
                    .when(index >= columns, |tile| tile.border_t_1())
                    .child(
                        div()
                            .text_size(px(SMALL))
                            .line_height(px(18.))
                            .text_color(rgb(INK2))
                            .one_line()
                            .child(label),
                    )
                    .child(
                        div()
                            .mb(px(8.))
                            .text_size(px(21.))
                            .line_height(px(29.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(INK))
                            .whitespace_nowrap()
                            .child(value),
                    )
                    .child(spark(&values, hot, accent)),
            );
        }
        row
    }

    fn savings_and_budget(
        &self,
        view: &UsageView,
        room: f32,
        cx: &mut Cx<'_>,
    ) -> impl IntoElement + use<> {
        let accent = self.theme().accent;
        let half = half_width(room);
        let cost = view.total.cost;
        let cached = if view.input > 0 {
            view.cached as f64 / view.input as f64
        } else {
            0.
        };
        let savings = if view.savings > 0. {
            div()
                .child(figure(format!("Cache saved {}", dollars(view.savings, 0))))
                .child(
                    note(format!(
                        "{} instead of {}",
                        dollars(cost, 0),
                        dollars(cost + view.savings, 0)
                    ))
                    .mb(px(12.)),
                )
                .child(gauge(cost / (cost + view.savings), half, accent))
        } else {
            div()
                .child(figure(format!(
                    "{} tokens",
                    compact(view.total.tokens as f64)
                )))
                .child(note("No cache savings to show yet").mb(px(12.)))
                .child(gauge(0., half, accent))
        };
        let right = match self.budget() {
            None => div()
                .child(figure(format!("{:.0}% from cache", cached * 100.)))
                .child(
                    note(format!(
                        "{} of {} input tokens",
                        compact(view.cached as f64),
                        compact(view.input as f64)
                    ))
                    .mb(px(12.)),
                )
                .child(gauge(cached, half, accent)),
            Some((name, saved)) => {
                let limit = self.budget_draft(cx).unwrap_or(saved);
                let left = limit.map(|limit| limit - cost);
                let (title, share, color) = match (limit, left) {
                    (Some(limit), Some(left)) if left >= 0. => {
                        (format!("{} left", dollars(left, 0)), cost / limit, accent)
                    }
                    (Some(_), Some(left)) => {
                        (format!("{} over budget", dollars(-left, 0)), 1., WARN)
                    }
                    _ => ("No budget set".into(), 0., accent),
                };
                div()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(12.))
                            .child(figure(title).one_line())
                            .child(
                                div()
                                    .flex_none()
                                    .w(px(92.))
                                    .h(px(32.))
                                    .px(px(10.))
                                    .rounded(px(8.))
                                    .bg(rgb(RAISED))
                                    .flex()
                                    .items_center()
                                    .gap(px(3.))
                                    .text_size(px(BODY))
                                    .text_color(rgb(INK2))
                                    .child("$")
                                    .child(self.budget_field.clone()),
                            ),
                    )
                    .child(note(name).mb(px(12.)))
                    .child(gauge(share, half, color))
            }
        };
        pair(room, savings, right)
    }

    fn work_map(&self, history: &History, room: f32, cx: &mut Cx<'_>) -> impl IntoElement + use<> {
        const LEFT: f32 = 36.;
        const ROW: f32 = 17.;
        const BARS: f32 = 58.;
        let accent = self.theme().accent;
        let Some((peak_day, peak_hour)) = history.peaks() else {
            return div();
        };
        let cell = (room - LEFT) / 24.;
        let highest = history
            .weekday_hour
            .iter()
            .flatten()
            .copied()
            .max()
            .unwrap_or(1) as f64;
        let hour_totals: Vec<u64> = (0..24).map(|hour| history.hour_total(hour)).collect();
        let tallest = hour_totals.iter().copied().max().unwrap_or(1).max(1);
        // Weeks read Monday to Sunday, but the data counts from Sunday.
        let order = [1usize, 2, 3, 4, 5, 6, 0];
        let mut sheet = Sheet::default();
        for (hour, total) in hour_totals.iter().enumerate() {
            let rows = (*total as f64 / tallest as f64 * 8.).ceil() as usize;
            let alpha = if hour == peak_hour { 0xFF } else { 0x80 };
            for row in 0..rows {
                let y = BARS - 2. - (row + 1) as f32 * 7. + 2.;
                let x = LEFT + hour as f32 * cell;
                sheet.rounded(x, y, cell - 2., 5., with_alpha(accent, alpha), 1.5);
            }
        }
        for (row, &day) in order.iter().enumerate() {
            for (hour, &tokens) in history.weekday_hour[day].iter().enumerate() {
                let value = tokens as f64;
                let alpha = if value > 0. {
                    level(value, highest, [0x29, 0x52, 0x85, 0xBF, 0xFF])
                } else {
                    0x0F
                };
                let (x, y) = (LEFT + hour as f32 * cell, BARS + row as f32 * ROW);
                sheet.rounded(x, y, cell - 2., 15., with_alpha(accent, alpha), 2.5);
            }
        }
        let text = match self.hovered_map {
            Some((day, hour)) => format!(
                "{}, {} to {}: {} tokens",
                WEEKDAYS[day],
                clock_hour(hour as u32),
                clock_hour(hour as u32 + 1),
                compact(history.weekday_hour[day][hour] as f64)
            ),
            None => format!("{}s are the busiest. All time.", WEEKDAYS[peak_day]),
        };
        let height = BARS + 7. * ROW + 22.;
        let labels = order.iter().enumerate().map(|(row, &day)| {
            small_label(
                0.,
                BARS + row as f32 * ROW - 1.,
                WEEKDAYS[day][..3].to_owned(),
            )
        });
        let hours = (0..24).step_by(6).map(|hour| {
            small_label(
                LEFT + hour as f32 * cell,
                BARS + 7. * ROW + 2.,
                clock_hour(hour),
            )
        });
        section()
            .child(figure(format!(
                "You work most around {}",
                clock_hour(peak_hour as u32)
            )))
            .child(note(text).mb(px(12.)))
            .child(
                self.pointer_area("work-map", room, height, cx, move |this, at| {
                    let next = at.and_then(|at| {
                        let (hour, row) = ((at.x - LEFT) / cell, (at.y - BARS) / ROW);
                        ((0. ..24.).contains(&hour) && (0. ..7.).contains(&row))
                            .then(|| (order[row as usize], hour as usize))
                    });
                    std::mem::replace(&mut this.hovered_map, next) != next
                })
                .child(sheet.element(room, height).absolute())
                .children(labels)
                .children(hours),
            )
    }

    fn streak_and_records(
        &self,
        history: &History,
        room: f32,
        cx: &mut Cx<'_>,
    ) -> impl IntoElement + use<> {
        const PITCH: f32 = 16.;
        let accent = self.theme().accent;
        let metric = self.metric;
        let highest = history
            .days
            .iter()
            .map(|day| day.amount.get(metric))
            .fold(0., f64::max);
        let offset = history.first_weekday;
        let mut sheet = Sheet::default();
        for (index, day) in history.days.iter().enumerate() {
            let slot = index + offset;
            let alpha = if day.requests > 0 {
                level(
                    day.amount.get(metric),
                    highest,
                    [0x3D, 0x6B, 0x9E, 0xCC, 0xFF],
                )
            } else {
                0x14
            };
            let (x, y) = ((slot / 7) as f32 * PITCH, (slot % 7) as f32 * PITCH);
            sheet.rounded(x, y, 14., 14., with_alpha(accent, alpha), 2.5);
        }
        let weeks = (history.days.len() + offset).div_ceil(7) as f32;
        let text = match self.hovered_day.and_then(|index| history.days.get(index)) {
            Some(day) => format!(
                "{}: {}",
                day.date,
                amount(metric, day.amount.get(metric), 2)
            ),
            None => format!(
                "Active {} of the last {} days",
                history.active_days,
                history.days.len()
            ),
        };
        let count = history.days.len();
        let calendar = self
            .pointer_area(
                "calendar",
                weeks * PITCH,
                7. * PITCH,
                cx,
                move |this, at| {
                    let next = at.and_then(|at| {
                        let slot = (at.x / PITCH) as usize * 7 + (at.y / PITCH) as usize;
                        slot.checked_sub(offset).filter(|index| *index < count)
                    });
                    std::mem::replace(&mut this.hovered_day, next) != next
                },
            )
            .child(sheet.element(weeks * PITCH, 7. * PITCH));

        let mut records = div().child(figure("Your records").mb(px(8.)));
        for (index, record) in history.records.iter().enumerate() {
            let value = if record.task_ms > 0 {
                work_time(record.task_ms)
            } else {
                dollars(record.amount.cost, 2)
            };
            records = records.child(
                div()
                    .py(px(8.))
                    .when(index > 0, |row| row.border_t_1().border_color(rgba(LINE)))
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(BODY))
                            .line_height(px(19.))
                            .child(record.label)
                            .child(
                                div()
                                    .one_line()
                                    .text_size(px(SMALL))
                                    .text_color(rgb(INK2))
                                    .child(record.detail.clone()),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(17.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(value),
                    ),
            );
        }
        let streak = div()
            .child(figure(match history.streak {
                0 => "No streak right now".to_owned(),
                1 => "1 day in a row".to_owned(),
                days => format!("{days} days in a row"),
            }))
            .child(note(text).mb(px(12.)))
            .child(calendar);
        pair(room, streak, records)
    }

    fn details(&self, view: &UsageView, room: f32, cx: &mut Cx<'_>) -> impl IntoElement + use<> {
        let open = self.details_open;
        let toggle = press(
            div()
                .id("details")
                .mt(px(20.))
                .flex()
                .items_center()
                .gap(px(8.))
                .py(px(3.))
                .rounded(px(6.))
                .text_size(px(BODY))
                .text_color(rgb(INK2))
                .hover(|style| style.text_color(rgb(INK)))
                .child(chevron(open))
                .child("Models and plans"),
            cx,
            |this, _| this.details_open = !this.details_open,
        );
        div()
            .flex()
            .flex_col()
            .child(div().flex().child(toggle))
            .when(open, |details| {
                details
                    .child(self.model_list(view, room, cx))
                    .child(self.plans(cx))
                    .child(self.fine_print(cx))
            })
    }

    fn model_list(&self, view: &UsageView, room: f32, cx: &mut Cx<'_>) -> gpui::Div {
        let metric = self.metric;
        let mut models: Vec<&ModelRow> = view.models.iter().collect();
        models.sort_by(|a, b| {
            (b.amount.get(metric).total_cmp(&a.amount.get(metric)))
                .then(b.amount.tokens.cmp(&a.amount.tokens))
        });
        let highest = models
            .first()
            .map_or(1., |model| model.amount.get(metric))
            .max(f64::MIN_POSITIVE);
        let mut list = div().mt(px(8.)).flex().flex_col();
        for (index, model) in models.into_iter().enumerate() {
            let key = format!("{}/{}", model.provider, model.model);
            let open = self.open_model.as_ref() == Some(&key);
            let value = if metric == Metric::Cost && !model.priced {
                "No price".to_owned()
            } else {
                amount(metric, model.amount.get(metric), 2)
            };
            let share = (model.amount.get(metric) / highest) as f32;
            let name = if model.model.is_empty() {
                format!("{} (unnamed)", provider_display(&model.provider))
            } else {
                model.model.clone()
            };
            let row = div()
                .id(("model", index))
                .flex()
                .items_center()
                .gap(px(12.))
                .px(px(5.))
                .py(px(6.))
                .rounded(px(7.))
                .hover(|style| style.bg(rgba(HOVER)))
                .text_size(px(BODY))
                .line_height(px(19.))
                .child(logo(&self.assets, &model.provider, 20.))
                .child(div().w(px(room * 0.34)).flex_none().one_line().child(name))
                .child(
                    div().flex_1().h(px(8.)).child(
                        div()
                            .h_full()
                            .w(relative(if share > 0. { share.max(0.004) } else { 0. }))
                            .rounded_r(px(4.))
                            .bg(rgb(view.agents.color(&model.provider))),
                    ),
                )
                .child(
                    div()
                        .text_color(rgb(if value == "No price" { WARN } else { INK }))
                        .child(value),
                )
                .child(chevron(open));
            list = list
                .child(press(row, cx, move |this, _| {
                    this.open_model = (!open).then(|| key.clone());
                }))
                .when(open, |list| list.child(model_facts(model)));
        }
        list
    }

    fn plans(&self, cx: &mut Cx<'_>) -> gpui::Div {
        let plans = &self.presence.config.subscriptions;
        let used = |provider: &str| -> f64 {
            self.bundle.as_ref().map_or(0., |bundle| {
                bundle
                    .month
                    .daily_by_provider
                    .get(provider)
                    .into_iter()
                    .flatten()
                    .filter_map(|day| day.estimated_cost_usd)
                    .sum()
            })
        };
        let mut list = div().child(heading("Plans, last 30 days"));
        for (index, plan) in plans.iter().enumerate() {
            let value = used(&plan.provider);
            let removed = plan.clone();
            let times = value / plan.monthly_usd.max(0.01);
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .px(px(6.))
                    .py(px(7.))
                    .border_t_1()
                    .border_color(rgba(LINE))
                    .text_size(px(BODY))
                    .child(logo(&self.assets, &plan.provider, 20.))
                    .child(div().child(plan.name.clone()))
                    .child(
                        div()
                            .flex_1()
                            .text_color(rgb(INK3))
                            .child(format!("{} a month", dollars(plan.monthly_usd, 0))),
                    )
                    .child(format!("{} of API use, {times:.1}×", dollars(value, 0)))
                    .child(text_button(
                        ("remove-plan", index),
                        "Remove",
                        cx,
                        move |this, _| {
                            this.presence.remove_subscription(&removed);
                        },
                    )),
            );
        }
        let missing = PLAN_PRESETS
            .iter()
            .enumerate()
            .filter(|(_, (_, provider, price))| {
                !plans.iter().any(|plan| {
                    plan.provider == *provider && (plan.monthly_usd - price).abs() < 0.01
                })
            });
        let mut add = div().mt(px(10.)).flex().flex_wrap().gap(px(8.));
        for (index, &(name, provider, price)) in missing {
            let label = format!("Add {name}, {} a month", dollars(price, 0));
            add = add.child(button(("add-plan", index), label, cx, move |this, _| {
                this.presence.add_subscription(SubscriptionPlan {
                    name: name.into(),
                    provider: provider.into(),
                    monthly_usd: price,
                });
            }));
        }
        list.child(add)
    }

    fn fine_print(&self, cx: &mut Cx<'_>) -> gpui::Div {
        let snapshot = self
            .bundle
            .as_ref()
            .map(|bundle| bundle.for_period(self.period));
        let mut lines = vec![
            "Costs are what the same work would cost at standard API prices, not your bill."
                .to_owned(),
        ];
        if let Some(snapshot) = snapshot {
            if !snapshot.pricing_checked_at.is_empty() {
                lines.push(format!("Prices checked {}.", snapshot.pricing_checked_at));
            }
            let age = format_relative_time(snapshot.refreshed_at_ms, crate::now_ms());
            lines.push(format!(
                "Read {} log files, updated {}.",
                snapshot.scanned_files,
                age.to_lowercase()
            ));
            lines.extend(snapshot.warnings.iter().cloned());
        }
        let refresh = text_button("refresh", "Update now", cx, |this, _| this.refresh_now());
        div()
            .child(heading("About these numbers"))
            .children(lines.into_iter().map(|line| {
                div()
                    .text_size(px(SMALL))
                    .line_height(px(19.))
                    .text_color(rgb(INK2))
                    .child(line)
            }))
            .child(div().mt(px(4.)).ml(px(-6.)).flex().child(refresh))
    }
}

fn model_facts(model: &ModelRow) -> gpui::Div {
    facts(vec![
        ("Input", count_or_unknown(model.input)),
        ("From cache", count_or_unknown(model.cached)),
        ("Output", count_or_unknown(model.output)),
        ("Reasoning", count_or_unknown(model.reasoning)),
        ("Requests", compact(model.requests as f64)),
        (
            "Agent time",
            model.task_ms.map_or("Unknown".into(), work_time),
        ),
    ])
    .pl(px(38.))
    .pb(px(12.))
}

fn centered_label(top: f32, slot: f32, text: String, color: u32) -> gpui::Div {
    const WIDTH: f32 = 120.;
    div()
        .absolute()
        .top(px(top))
        .left(px((slot - WIDTH) / 2.))
        .w(px(WIDTH))
        .flex()
        .justify_center()
        .whitespace_nowrap()
        .text_size(px(SMALL))
        .line_height(px(18.))
        .text_color(rgb(color))
        .child(text)
}

fn small_label(left: f32, top: f32, text: String) -> gpui::Div {
    div()
        .absolute()
        .left(px(left))
        .top(px(top))
        .whitespace_nowrap()
        .text_size(px(12.))
        .line_height(px(17.))
        .text_color(rgb(INK3))
        .child(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comparisons_use_plain_words() {
        assert_eq!(against_usual(240., 100., "day"), "2.4× your usual day");
        assert_eq!(against_usual(103., 100., "week"), "About your usual week");
        assert_eq!(
            against_usual(80., 100., "week"),
            "20% below your usual week"
        );
        assert_eq!(against_usual(5., 0., "day"), "");
        assert_eq!(joined([String::new(), "on pace".into()]), "on pace");
    }

    #[test]
    fn blocks_never_overstate_small_amounts() {
        let plan = Skyline {
            pitch: 12.,
            slot: 90.,
            width: 6,
            unit: 80.,
        };
        assert_eq!(
            [0., 5., 39., 41., 800.].map(|v| plan.blocks(v)),
            [0, 0, 0, 1, 10]
        );
        assert_eq!(plan.height(800.), 24.);
    }

    #[test]
    fn stronger_days_never_look_weaker() {
        let steps = [1, 2, 3, 4, 5];
        let levels: Vec<u8> = (0..=10).map(|v| level(f64::from(v), 10., steps)).collect();
        assert!(levels.is_sorted());
        assert_eq!((levels[0], levels[10]), (1, 5));
    }
}
