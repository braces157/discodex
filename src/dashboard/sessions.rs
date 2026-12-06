use std::{cmp::Ordering, collections::BTreeSet};

use chrono::{Local, TimeZone};
use gpui::{Context, FontWeight, IntoElement, ObjectFit, div, img, prelude::*, px, rgb, rgba};

use super::{
    Action, Dashboard,
    controls::chip_button,
    format::{compact, duration, format_relative_time, money, unknown},
    theme::{
        ACCENT_AMBER, ACCENT_AMBER_BORDER, ACCENT_AMBER_SOFT, ACCENT_CALLS, ACCENT_COST,
        ACCENT_LIME, ACCENT_POS, ACCENT_REASONING, Assets, BG_ELEVATED, BG_HOVER, BG_RECESSED,
        BG_ROW_HOVER, BG_SURFACE, BORDER_STRONG, BORDER_SUBTLE, FONT_ICON, FONT_MONO, TEXT_MUTED,
        TEXT_PRIMARY, TEXT_SECONDARY, provider_display,
    },
};
use crate::usage::{ProjectSummary, SessionSummary};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionSort {
    Recent,
    Cost,
    Tokens,
    Cache,
}

pub struct SessionsViewParams<'a> {
    pub sessions: &'a [SessionSummary],
    pub projects: &'a [ProjectSummary],
    pub assets: &'a Assets,
    pub project_filter: Option<&'a str>,
    pub sort: SessionSort,
    pub expanded: &'a BTreeSet<(String, String)>,
    pub visible_limit: usize,
    pub now_ms: i64,
}

fn session_tokens(s: &SessionSummary) -> u64 {
    s.input_tokens
        .unwrap_or(0)
        .saturating_add(s.output_tokens.unwrap_or(0))
}

fn session_cache_pct(s: &SessionSummary) -> Option<f64> {
    match (s.cached_input_tokens, s.input_tokens) {
        (Some(c), Some(i)) if i > 0 => Some((c as f64 / i as f64) * 100.0),
        _ => None,
    }
}

fn opt_tokens(v: Option<u64>) -> String {
    v.map(compact).unwrap_or_else(|| "—".to_owned())
}

fn detail_cell(label: &'static str, value: String, color: u32) -> impl IntoElement {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(
            div()
                .text_size(px(10.))
                .text_color(rgb(TEXT_MUTED))
                .truncate()
                .child(label),
        )
        .child(
            div()
                .font_family(FONT_MONO)
                .text_size(px(11.))
                .text_color(rgb(color))
                .truncate()
                .child(value),
        )
}

fn format_timestamp(ms: i64) -> String {
    if ms <= 0 {
        return "Undated".to_owned();
    }
    Local
        .timestamp_millis_opt(ms)
        .single()
        .map(|dt| dt.format("%b %d · %H:%M").to_string())
        .unwrap_or_else(|| "Undated".to_owned())
}

pub fn render_sessions_view(
    params: SessionsViewParams<'_>,
    cx: &mut Context<Dashboard>,
) -> impl IntoElement + use<> {
    let mut filtered: Vec<&SessionSummary> = params
        .sessions
        .iter()
        .filter(|s| params.project_filter.is_none_or(|proj| s.project == proj))
        .collect();

    filtered.sort_by(|a, b| match params.sort {
        SessionSort::Recent => b
            .last_seen_ms
            .cmp(&a.last_seen_ms)
            .then_with(|| session_tokens(b).cmp(&session_tokens(a)))
            .then_with(|| a.session_id.cmp(&b.session_id)),
        SessionSort::Cost => b
            .estimated_cost_usd
            .unwrap_or(-1.0)
            .partial_cmp(&a.estimated_cost_usd.unwrap_or(-1.0))
            .unwrap_or(Ordering::Equal)
            .then_with(|| session_tokens(b).cmp(&session_tokens(a)))
            .then_with(|| b.last_seen_ms.cmp(&a.last_seen_ms)),
        SessionSort::Tokens => session_tokens(b)
            .cmp(&session_tokens(a))
            .then_with(|| b.requests.cmp(&a.requests))
            .then_with(|| b.last_seen_ms.cmp(&a.last_seen_ms)),
        SessionSort::Cache => session_cache_pct(b)
            .unwrap_or(-1.0)
            .partial_cmp(&session_cache_pct(a).unwrap_or(-1.0))
            .unwrap_or(Ordering::Equal)
            .then_with(|| session_tokens(b).cmp(&session_tokens(a))),
    });

    let total_matching = filtered.len();
    let visible_slice = &filtered[..total_matching.min(params.visible_limit)];
    let remaining = total_matching.saturating_sub(visible_slice.len());

    // Quick project filter bar
    let mut filter_chips = Vec::new();
    filter_chips.push(
        chip_button(
            "sess-proj-all",
            "All projects",
            params.project_filter.is_none(),
            Action::ProjectFilter(None),
            cx,
        )
        .into_any_element(),
    );
    for (idx, proj) in params.projects.iter().take(7).enumerate() {
        let active = params.project_filter == Some(proj.project.as_str());
        filter_chips.push(
            chip_button(
                ("sess-proj-chip", idx),
                proj.project.clone(),
                active,
                Action::ProjectFilter(Some(proj.project.clone())),
                cx,
            )
            .into_any_element(),
        );
    }

    let filter_bar = div()
        .bg(rgb(BG_SURFACE))
        .border_1()
        .border_color(rgba(BORDER_SUBTLE))
        .rounded(px(10.))
        .px(px(12.))
        .py(px(9.))
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(5.))
        .children(filter_chips);

    let sort_pill = |id: &'static str, label: &'static str, target: SessionSort| {
        let selected = params.sort == target;
        div()
            .id(id)
            .px(px(6.5))
            .py(px(2.5))
            .rounded(px(5.))
            .cursor_pointer()
            .text_size(px(10.5))
            .border_1()
            .border_color(rgba(if selected { BORDER_STRONG } else { 0x00000000 }))
            .bg(if selected {
                rgba((BG_ELEVATED << 8) | 0xFF)
            } else {
                rgba(0x00000000)
            })
            .text_color(rgb(if selected {
                ACCENT_LIME
            } else {
                TEXT_SECONDARY
            }))
            .when(selected, |d| d.font_weight(FontWeight::MEDIUM))
            .hover(move |style| {
                let style = if selected {
                    style
                } else {
                    style.bg(rgba(BG_HOVER))
                };
                style.text_color(rgb(if selected { ACCENT_LIME } else { TEXT_PRIMARY }))
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.act(Action::SessionSort(target), cx);
            }))
            .child(label)
    };

    let mut rows = Vec::with_capacity(visible_slice.len());
    for (idx, session) in visible_slice.iter().enumerate() {
        let key = (session.provider.clone(), session.session_id.clone());
        let is_expanded = params.expanded.contains(&key);
        let tok = session_tokens(session);
        let cache_note = session_cache_pct(session)
            .filter(|v| *v > 0.5)
            .map(|v| format!(" · {:.0}% cache", v))
            .unwrap_or_default();
        let time_note = session
            .task_time_ms
            .filter(|ms| *ms > 0)
            .map(|ms| format!(" · {}", duration(ms)))
            .unwrap_or_default();
        let recency = if session.last_seen_ms > 0 {
            format_relative_time(session.last_seen_ms, params.now_ms)
        } else {
            "Undated".to_owned()
        };
        let calls_word = if session.requests == 1 {
            "call"
        } else {
            "calls"
        };
        let meta = format!(
            "{} · {recency} · {} {calls_word} · {}{cache_note}{time_note}",
            provider_display(&session.provider),
            compact(session.requests),
            compact(tok),
        );

        let (cost_str, cost_color) = match session.estimated_cost_usd {
            Some(c) => {
                let mut label = money(c);
                if session.cost_partial {
                    label.push('*');
                }
                (label, TEXT_PRIMARY)
            }
            None => ("Unpriced".to_owned(), TEXT_MUTED),
        };

        let icon = params.assets.provider_icon(&session.provider);
        let badge_letter = provider_display(&session.provider)
            .chars()
            .next()
            .unwrap_or('?')
            .to_uppercase()
            .to_string();

        let effort = session.effort.trim();
        let show_effort = !effort.is_empty() && !effort.eq_ignore_ascii_case("unknown");
        let short_handle = session
            .session_id
            .strip_prefix("s-")
            .map(|h| format!("#{}", &h[..h.len().min(6)]))
            .unwrap_or_else(|| {
                format!(
                    "#{}",
                    &session.session_id[..session.session_id.len().min(6)]
                )
            });
        let primary_model = unknown(&session.primary_model);

        let row_header = div()
            .id(("session-row", idx))
            .px(px(12.))
            .py(px(9.5))
            .cursor_pointer()
            .hover(|s| s.bg(rgba(BG_ROW_HOVER)))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.act(Action::ToggleSession(key.clone()), cx);
            }))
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
                    .gap(px(9.))
                    .child(match icon {
                        Some(src) => img(src)
                            .size(px(20.))
                            .rounded(px(5.))
                            .object_fit(ObjectFit::Contain)
                            .into_any_element(),
                        None => div()
                            .size(px(20.))
                            .rounded(px(5.))
                            .bg(rgb(BG_ELEVATED))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(10.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(TEXT_SECONDARY))
                            .child(badge_letter)
                            .into_any_element(),
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.5))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(rgb(TEXT_PRIMARY))
                                            .truncate()
                                            .child(session.project.clone()),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .px(px(5.5))
                                            .py(px(1.))
                                            .rounded(px(4.))
                                            .bg(rgb(BG_ELEVATED))
                                            .font_family(FONT_MONO)
                                            .text_size(px(9.5))
                                            .text_color(rgb(TEXT_SECONDARY))
                                            .child(primary_model),
                                    )
                                    .when(show_effort, |d| {
                                        d.child(
                                            div()
                                                .flex_shrink_0()
                                                .px(px(5.))
                                                .py(px(1.))
                                                .rounded(px(4.))
                                                .bg(rgb(BG_ELEVATED))
                                                .font_family(FONT_MONO)
                                                .text_size(px(9.))
                                                .text_color(rgb(ACCENT_REASONING))
                                                .child(effort.to_owned()),
                                        )
                                    })
                                    .when(session.archived, |d| {
                                        d.child(
                                            div()
                                                .flex_shrink_0()
                                                .px(px(5.))
                                                .py(px(1.))
                                                .rounded(px(4.))
                                                .bg(rgba(ACCENT_AMBER_SOFT))
                                                .border_1()
                                                .border_color(rgba(ACCENT_AMBER_BORDER))
                                                .font_family(FONT_MONO)
                                                .text_size(px(9.))
                                                .text_color(rgb(ACCENT_AMBER))
                                                .child("Saved"),
                                        )
                                    })
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .font_family(FONT_MONO)
                                            .text_size(px(9.5))
                                            .text_color(rgb(TEXT_MUTED))
                                            .child(short_handle),
                                    ),
                            )
                            .child(
                                div()
                                    .font_family(FONT_MONO)
                                    .text_size(px(10.5))
                                    .text_color(rgb(TEXT_MUTED))
                                    .truncate()
                                    .child(meta),
                            ),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .font_family(FONT_MONO)
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(cost_color))
                            .child(cost_str),
                    )
                    .child(
                        div()
                            .font_family(FONT_ICON)
                            .text_size(px(10.))
                            .text_color(rgb(TEXT_MUTED))
                            .child(if is_expanded { "\u{E70E}" } else { "\u{E70D}" }),
                    ),
            );

        let drawer = is_expanded.then(|| {
            let saved_str = session
                .cache_savings_usd
                .map(money)
                .unwrap_or_else(|| "—".to_owned());
            let task_str = session
                .task_time_ms
                .map(duration)
                .unwrap_or_else(|| "—".to_owned());
            let models_list = if session.models.is_empty() {
                "Unknown".to_owned()
            } else {
                session.models.join(", ")
            };
            let source_label = if session.archived {
                "Saved archive snapshot (source log deleted)".to_owned()
            } else {
                "Live local harness log".to_owned()
            };
            div()
                .bg(rgb(BG_RECESSED))
                .border_t_1()
                .border_color(rgba(BORDER_SUBTLE))
                .px(px(14.))
                .py(px(10.))
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(
                    div()
                        .flex()
                        .gap(px(12.))
                        .child(detail_cell(
                            "Input",
                            opt_tokens(session.input_tokens),
                            ACCENT_LIME,
                        ))
                        .child(detail_cell(
                            "Cached Read",
                            opt_tokens(session.cached_input_tokens),
                            ACCENT_COST,
                        ))
                        .child(detail_cell(
                            "Cache Write",
                            opt_tokens(session.cache_write_tokens),
                            ACCENT_AMBER,
                        ))
                        .child(detail_cell(
                            "Output",
                            opt_tokens(session.output_tokens),
                            ACCENT_CALLS,
                        ))
                        .child(detail_cell(
                            "Reasoning",
                            opt_tokens(session.reasoning_tokens),
                            ACCENT_REASONING,
                        )),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(12.))
                        .child(detail_cell("Cache Saved", saved_str, ACCENT_POS))
                        .child(detail_cell("Task Time", task_str, TEXT_PRIMARY))
                        .child(detail_cell(
                            "Started",
                            format_timestamp(session.started_at_ms),
                            TEXT_SECONDARY,
                        ))
                        .child(detail_cell(
                            "Last Activity",
                            format_timestamp(session.last_seen_ms),
                            TEXT_SECONDARY,
                        )),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .font_family(FONT_MONO)
                                .text_size(px(10.))
                                .text_color(rgb(TEXT_MUTED))
                                .truncate()
                                .child(format!("Models: {models_list}")),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(10.))
                                .text_color(rgb(if session.archived {
                                    ACCENT_AMBER
                                } else {
                                    TEXT_MUTED
                                }))
                                .child(source_label),
                        ),
                )
        });

        rows.push(
            div()
                .border_t_1()
                .border_color(rgba(BORDER_SUBTLE))
                .child(row_header)
                .children(drawer),
        );
    }

    let list_card = div()
        .bg(rgb(BG_SURFACE))
        .border_1()
        .border_color(rgba(BORDER_SUBTLE))
        .rounded(px(10.))
        .overflow_hidden()
        .child(
            div()
                .bg(rgb(BG_RECESSED))
                .px(px(12.))
                .py(px(8.))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(TEXT_PRIMARY))
                                .child("Sessions"),
                        )
                        .child(
                            div()
                                .font_family(FONT_MONO)
                                .text_size(px(10.5))
                                .text_color(rgb(TEXT_MUTED))
                                .child(match params.project_filter {
                                    Some(p) => format!("{total_matching} in {p}"),
                                    None => format!("{total_matching} total"),
                                }),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(2.))
                        .child(sort_pill("sess-sort-recent", "Recent", SessionSort::Recent))
                        .child(sort_pill("sess-sort-cost", "Cost", SessionSort::Cost))
                        .child(sort_pill("sess-sort-tokens", "Tokens", SessionSort::Tokens))
                        .child(sort_pill("sess-sort-cache", "Cache %", SessionSort::Cache)),
                ),
        )
        .children(rows)
        .when(remaining > 0, |card| {
            card.child(
                div()
                    .border_t_1()
                    .border_color(rgba(BORDER_SUBTLE))
                    .px(px(12.))
                    .py(px(9.))
                    .flex()
                    .justify_center()
                    .child(chip_button(
                        "sessions-load-more",
                        format!("Show more ({remaining} remaining)"),
                        false,
                        Action::LoadMoreSessions,
                        cx,
                    )),
            )
        });

    div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .child(filter_bar)
        .child(list_card)
}
