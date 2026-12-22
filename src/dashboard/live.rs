use std::collections::BTreeSet;

use gpui::{Context, FontWeight, IntoElement, ObjectFit, div, img, prelude::*, px, rgb, rgba};

use super::{
    Action, Dashboard, DashboardTab,
    controls::chip_button,
    format::{format_cost, format_count, format_relative_time},
    table::{ProviderBadge, table_card},
    theme::{
        ACCENT_AMBER, ACCENT_COST, ACCENT_ERR, ACCENT_ERR_BORDER, ACCENT_ERR_SOFT, ACCENT_LIME,
        ACCENT_POS, ACCENT_POS_BORDER, ACCENT_POS_SOFT, ACCENT_REASONING, Assets, BG_ELEVATED,
        BG_RECESSED, BG_ROW_HOVER, BG_SURFACE, BORDER_STRONG, BORDER_SUBTLE, FONT_ICON, FONT_MONO,
        TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY, provider_display, with_alpha,
    },
};
use crate::{
    events::{StepItem, StepStatus, StepSummary},
    live_agents::{CompletedAgentEntry, LiveAgentEntry, LiveAgentSnapshot, format_duration_short},
    usage::SessionSummary,
};

pub struct LiveViewParams<'a> {
    pub snapshot: Option<&'a LiveAgentSnapshot>,
    pub recent_sessions: &'a [SessionSummary],
    pub assets: &'a Assets,
    pub notify_on_complete: bool,
    pub min_duration_secs: u64,
    pub now_ms: i64,
    pub expanded_completed: &'a BTreeSet<(String, i64)>,
}

pub fn render_live_view(
    params: LiveViewParams<'_>,
    cx: &mut Context<Dashboard>,
) -> impl IntoElement + use<> {
    let active = params.snapshot.map(|s| s.active.as_slice()).unwrap_or(&[]);
    let completed = params
        .snapshot
        .map(|s| s.recent_completed.as_slice())
        .unwrap_or(&[]);

    let header_strip = live_summary(active, completed.len(), &params, cx);
    let active_section = running_agents(active, &params);
    let completed_section =
        (!completed.is_empty()).then(|| completed_agents(completed, &params, cx));
    let recent_history_section =
        render_recent_history_section(params.recent_sessions, params.assets, params.now_ms, cx);

    div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .child(header_strip)
        .child(active_section)
        .children(completed_section)
        .children(recent_history_section)
}

fn live_summary(
    active: &[LiveAgentEntry],
    completed_count: usize,
    params: &LiveViewParams<'_>,
    cx: &mut Context<Dashboard>,
) -> gpui::Div {
    let needs_input = active.iter().filter(|a| a.phase == "Needs input").count();
    let running_tools = active.iter().filter(|a| a.phase == "Running tools").count();
    let waiting = active.iter().filter(|a| a.phase == "Waiting").count();
    let thinking = active
        .len()
        .saturating_sub(needs_input + running_tools + waiting);
    let mut breakdown_parts = Vec::new();
    if needs_input > 0 {
        breakdown_parts.push(format!("{needs_input} needs input"));
    }
    if running_tools > 0 || (needs_input == 0 && waiting == 0) {
        breakdown_parts.push(if needs_input > 0 || waiting > 0 {
            format!("{running_tools} running")
        } else {
            format!("{running_tools} running tools")
        });
    }
    if thinking > 0 || (needs_input == 0 && waiting == 0) {
        breakdown_parts.push(format!("{thinking} thinking"));
    }
    if waiting > 0 {
        breakdown_parts.push(format!("{waiting} waiting"));
    }
    let active_breakdown = breakdown_parts.join(" · ");

    div()
        .flex()
        .gap(px(10.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .bg(rgb(BG_SURFACE))
                .border_1()
                .border_color(rgba(BORDER_SUBTLE))
                .rounded(px(10.))
                .p(px(12.))
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            div()
                                .size(px(7.))
                                .rounded_full()
                                .bg(rgb(if active.is_empty() {
                                    TEXT_MUTED
                                } else {
                                    ACCENT_POS
                                })),
                        )
                        .child(
                            div()
                                .text_size(px(10.5))
                                .text_color(rgb(TEXT_MUTED))
                                .child("Active Agents"),
                        ),
                )
                .child(
                    div()
                        .font_family(FONT_MONO)
                        .text_size(px(18.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(TEXT_PRIMARY))
                        .child(active.len().to_string()),
                )
                .child(
                    div()
                        .font_family(FONT_MONO)
                        .text_size(px(10.5))
                        .text_color(rgb(TEXT_SECONDARY))
                        .child(active_breakdown),
                ),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .bg(rgb(BG_SURFACE))
                .border_1()
                .border_color(rgba(BORDER_SUBTLE))
                .rounded(px(10.))
                .p(px(12.))
                .flex()
                .flex_col()
                .gap(px(5.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_size(px(10.5))
                                .text_color(rgb(TEXT_MUTED))
                                .child("Completion Alerts"),
                        )
                        .child(chip_button(
                            "toggle-notify-complete",
                            if params.notify_on_complete {
                                "Enabled"
                            } else {
                                "Muted"
                            },
                            params.notify_on_complete,
                            Action::ToggleNotifyOnComplete,
                            cx,
                        )),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(rgb(TEXT_SECONDARY))
                        .child(format!(
                            "Windows toast when a run ≥ {}s finishes",
                            params.min_duration_secs
                        )),
                )
                .child(
                    div()
                        .font_family(FONT_MONO)
                        .text_size(px(10.5))
                        .text_color(rgb(TEXT_MUTED))
                        .child(format!("{} completed this tray session", completed_count)),
                ),
        )
}

fn live_list(title: &'static str, caption: impl IntoElement, color: u32) -> gpui::Div {
    table_card().child(
        div()
            .bg(rgb(BG_RECESSED))
            .px(px(12.))
            .py(px(8.))
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(TEXT_PRIMARY))
                    .child(title),
            )
            .child(
                div()
                    .font_family(FONT_MONO)
                    .text_size(px(10.5))
                    .text_color(rgb(color))
                    .child(caption),
            ),
    )
}

fn running_agents(active: &[LiveAgentEntry], params: &LiveViewParams<'_>) -> gpui::AnyElement {
    if active.is_empty() {
        div()
            .bg(rgb(BG_SURFACE))
            .border_1()
            .border_color(rgba(BORDER_SUBTLE))
            .rounded(px(10.))
            .p(px(26.))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(6.))
            .child(
                div()
                    .size(px(34.))
                    .rounded(px(9.))
                    .bg(rgb(BG_ELEVATED))
                    .flex()
                    .items_center()
                    .justify_center()
                    .font_family(FONT_ICON)
                    .text_size(px(15.))
                    .text_color(rgb(TEXT_MUTED))
                    .child("\u{E9D9}"),
            )
            .child(
                div()
                    .mt(px(4.))
                    .text_size(px(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(TEXT_PRIMARY))
                    .child("No active AI agents right now"),
            )
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(rgb(TEXT_MUTED))
                    .child("Active runs across all 23 local harnesses stream here in real time."),
            )
            .into_any_element()
    } else {
        live_list("Running Now", format!("{} live", active.len()), ACCENT_POS)
            .children(active.iter().map(|entry| running_agent(entry, params)))
            .into_any_element()
    }
}

fn phase_badge(phase: &str) -> gpui::Div {
    let (background, border, text) = match phase {
        "Needs input" => (0x7AA2FF24, 0x7AA2FF55, 0x8FB3FF),
        "Running tools" => (ACCENT_POS_SOFT, ACCENT_POS_BORDER, ACCENT_POS),
        "Waiting" => (0x5EC4D424, 0x5EC4D455, 0x5EC4D4),
        _ => ((BG_ELEVATED << 8) | 0xFF, BORDER_SUBTLE, ACCENT_REASONING),
    };
    div()
        .flex_shrink_0()
        .px(px(6.))
        .py(px(1.))
        .rounded(px(4.))
        .bg(rgba(background))
        .border_1()
        .border_color(rgba(border))
        .font_family(FONT_MONO)
        .text_size(px(9.5))
        .text_color(rgb(text))
        .child(phase.to_owned())
}

fn running_agent(entry: &LiveAgentEntry, params: &LiveViewParams<'_>) -> gpui::Div {
    let elapsed_ms = if entry.started_at_ms > 0 {
        params.now_ms.saturating_sub(entry.started_at_ms).max(0) as u64
    } else {
        0
    };
    let mut detail_parts = vec![entry.provider_name.clone(), entry.activity.clone()];
    if let Some(file) = &entry.current_file {
        detail_parts.push(file.clone());
    }
    if let Some(stack) = &entry.project_stack {
        detail_parts.push(stack.clone());
    }
    let step_summary = StepSummary::from_steps(&entry.steps);

    let top_row = div()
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
                .gap(px(10.))
                .child(ProviderBadge::Running.render(params.assets, &entry.provider_slug))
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
                                .gap(px(6.))
                                .min_w_0()
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(rgb(TEXT_PRIMARY))
                                        .truncate()
                                        .child(entry.project.clone()),
                                )
                                .child(phase_badge(&entry.phase))
                                .when_some(step_summary, |d, summary| {
                                    d.child(render_step_count_badge(&summary, None))
                                })
                                .when_some(entry.agent.clone(), |d, agent| {
                                    d.child(
                                        div()
                                            .flex_shrink_0()
                                            .px(px(5.5))
                                            .py(px(1.))
                                            .rounded(px(4.))
                                            .bg(rgb(BG_ELEVATED))
                                            .font_family(FONT_MONO)
                                            .text_size(px(9.5))
                                            .text_color(rgb(TEXT_SECONDARY))
                                            .child(agent),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .font_family(FONT_MONO)
                                .text_size(px(10.5))
                                .text_color(rgb(TEXT_MUTED))
                                .truncate()
                                .child(detail_parts.join(" · ")),
                        ),
                ),
        )
        .child(
            div()
                .flex_shrink_0()
                .flex()
                .flex_col()
                .items_end()
                .gap(px(2.))
                .child(
                    div()
                        .font_family(FONT_MONO)
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(ACCENT_LIME))
                        .child(format_duration_short(elapsed_ms)),
                )
                .child(
                    div()
                        .font_family(FONT_MONO)
                        .text_size(px(10.))
                        .text_color(rgb(TEXT_MUTED))
                        .child(format_relative_time(entry.last_activity_ms, params.now_ms)),
                ),
        );

    let checklist = (!entry.steps.is_empty()).then(|| render_steps_checklist(&entry.steps));

    div()
        .border_t_1()
        .border_color(rgba(BORDER_SUBTLE))
        .px(px(12.))
        .py(px(10.))
        .hover(|s| s.bg(rgba(BG_ROW_HOVER)))
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(top_row)
        .children(checklist)
}

fn completed_agents(
    completed: &[CompletedAgentEntry],
    params: &LiveViewParams<'_>,
    cx: &mut Context<Dashboard>,
) -> gpui::Div {
    live_list("Recently Completed", "This session", TEXT_MUTED).children(
        completed
            .iter()
            .take(12)
            .enumerate()
            .map(|(index, done)| completed_agent(index, done, params, cx)),
    )
}

fn completed_agent(
    index: usize,
    done: &CompletedAgentEntry,
    params: &LiveViewParams<'_>,
    cx: &mut Context<Dashboard>,
) -> gpui::AnyElement {
    let icon = params.assets.provider_icon(&done.provider_slug);
    let subtitle = match &done.agent {
        Some(a) if !a.is_empty() => format!("{} · {a}", done.provider_name),
        _ => done.provider_name.clone(),
    };
    let step_summary = StepSummary::from_steps(&done.steps);
    let key = (done.id.clone(), done.completed_at_ms);
    let is_expanded = step_summary.is_some() && params.expanded_completed.contains(&key);

    let header = div()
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
                .when_some(icon, |row, src| {
                    row.child(
                        img(src)
                            .size(px(16.))
                            .rounded(px(4.))
                            .object_fit(ObjectFit::Contain),
                    )
                })
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(TEXT_PRIMARY))
                        .truncate()
                        .child(done.project.clone()),
                )
                .child(
                    div()
                        .font_family(FONT_MONO)
                        .text_size(px(10.5))
                        .text_color(rgb(TEXT_MUTED))
                        .truncate()
                        .child(subtitle),
                )
                .when_some(step_summary.clone(), |row, summary| {
                    row.child(render_step_count_badge(&summary, Some(is_expanded)))
                }),
        )
        .child(
            div()
                .flex_shrink_0()
                .font_family(FONT_MONO)
                .text_size(px(11.))
                .text_color(rgb(
                    if done.duration_ms >= params.min_duration_secs * 1_000 {
                        ACCENT_AMBER
                    } else {
                        TEXT_SECONDARY
                    },
                ))
                .child(format!(
                    "{} · {}",
                    format_duration_short(done.duration_ms),
                    format_relative_time(done.completed_at_ms, params.now_ms)
                )),
        );

    let checklist = is_expanded.then(|| render_steps_checklist(&done.steps));
    let row_base = div()
        .id(("live-completed", index))
        .border_t_1()
        .border_color(rgba(BORDER_SUBTLE))
        .px(px(12.))
        .py(px(8.))
        .flex()
        .flex_col()
        .gap(px(7.))
        .child(header)
        .children(checklist);

    if step_summary.is_some() {
        row_base
            .cursor_pointer()
            .hover(|s| s.bg(rgba(BG_ROW_HOVER)))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.act(Action::ToggleCompletedSteps(key.clone()), cx);
            }))
            .into_any_element()
    } else {
        row_base.into_any_element()
    }
}

fn render_recent_history_section(
    sessions: &[SessionSummary],
    assets: &Assets,
    now_ms: i64,
    cx: &mut Context<Dashboard>,
) -> Option<impl IntoElement + use<>> {
    if sessions.is_empty() {
        return None;
    }
    let mut ordered: Vec<&SessionSummary> = sessions.iter().collect();
    ordered.sort_by_key(|b| std::cmp::Reverse(b.last_seen_ms));
    let total_count = ordered.len();

    let rows = ordered
        .into_iter()
        .take(10)
        .enumerate()
        .map(|(index, sess)| recent_session(index, sess, assets, now_ms, cx))
        .collect::<Vec<_>>();
    Some(
        table_card()
            .child(
                div()
                    .bg(rgb(BG_RECESSED))
                    .px(px(12.))
                    .py(px(8.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(TEXT_PRIMARY))
                                    .child("Recent History"),
                            )
                            .child(
                                div()
                                    .font_family(FONT_MONO)
                                    .text_size(px(10.))
                                    .text_color(rgb(TEXT_MUTED))
                                    .child(format!("Last 7 days · {total_count} sessions")),
                            ),
                    )
                    .child(
                        div()
                            .id("live-view-all-sessions")
                            .px(px(7.))
                            .py(px(2.))
                            .rounded(px(5.))
                            .cursor_pointer()
                            .hover(|s| s.bg(rgba(BG_ROW_HOVER)).text_color(rgb(TEXT_PRIMARY)))
                            .text_size(px(10.5))
                            .text_color(rgb(TEXT_SECONDARY))
                            .child("View all →")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.act(Action::SelectTab(DashboardTab::Sessions), cx);
                            })),
                    ),
            )
            .children(rows),
    )
}

fn recent_session(
    index: usize,
    sess: &SessionSummary,
    assets: &Assets,
    now_ms: i64,
    cx: &mut Context<Dashboard>,
) -> gpui::Stateful<gpui::Div> {
    let icon = assets.provider_icon(&sess.provider);
    let provider_label = provider_display(&sess.provider);
    let model_badge = if !sess.primary_model.is_empty() {
        if !sess.effort.is_empty() {
            Some(format!("{} ({})", sess.primary_model, sess.effort))
        } else {
            Some(sess.primary_model.clone())
        }
    } else {
        None
    };
    let total_tokens = sess
        .input_tokens
        .unwrap_or(0)
        .saturating_add(sess.output_tokens.unwrap_or(0));
    let mut meta_parts = vec![provider_label];
    if total_tokens > 0 {
        meta_parts.push(format!("{} tok", format_count((Some(total_tokens), false))));
    }
    if let Some(dur) = sess.task_time_ms.filter(|&d| d > 0) {
        meta_parts.push(format_duration_short(dur));
    }
    let cost_label = sess
        .estimated_cost_usd
        .filter(|c| c.is_finite() && *c > 0.0)
        .map(|c| format_cost((Some(c), sess.cost_partial)));
    let project_name = if sess.project.trim().is_empty() {
        provider_display(&sess.provider)
    } else {
        sess.project.clone()
    };
    let drill_project = sess.project.clone();

    div()
        .id(("live-recent-history", index))
        .border_t_1()
        .border_color(rgba(BORDER_SUBTLE))
        .px(px(12.))
        .py(px(8.))
        .cursor_pointer()
        .hover(|s| s.bg(rgba(BG_ROW_HOVER)))
        .on_click(cx.listener(move |this, _, _, cx| {
            if !drill_project.trim().is_empty() {
                this.act(Action::DrillProject(drill_project.clone()), cx);
            } else {
                this.act(Action::SelectTab(DashboardTab::Sessions), cx);
            }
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
                .when_some(icon, |row, src| {
                    row.child(
                        img(src)
                            .size(px(18.))
                            .flex_shrink_0()
                            .rounded(px(4.))
                            .object_fit(ObjectFit::Contain),
                    )
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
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
                                        .child(project_name),
                                )
                                .when_some(model_badge, |row, badge| {
                                    row.child(
                                        div()
                                            .flex_shrink_0()
                                            .px(px(5.5))
                                            .py(px(1.))
                                            .rounded(px(4.))
                                            .bg(rgb(BG_ELEVATED))
                                            .font_family(FONT_MONO)
                                            .text_size(px(9.5))
                                            .text_color(rgb(TEXT_SECONDARY))
                                            .child(badge),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .font_family(FONT_MONO)
                                .text_size(px(10.))
                                .text_color(rgb(TEXT_MUTED))
                                .truncate()
                                .child(meta_parts.join(" · ")),
                        ),
                ),
        )
        .child(
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(px(10.))
                .when_some(cost_label, |right, cost| {
                    right.child(
                        div()
                            .font_family(FONT_MONO)
                            .text_size(px(11.))
                            .text_color(rgb(ACCENT_COST))
                            .child(cost),
                    )
                })
                .child(
                    div()
                        .font_family(FONT_MONO)
                        .text_size(px(10.5))
                        .text_color(rgb(TEXT_MUTED))
                        .child(format_relative_time(sess.last_seen_ms, now_ms)),
                ),
        )
}

fn render_step_count_badge(
    summary: &StepSummary,
    expanded: Option<bool>,
) -> impl IntoElement + use<> {
    let all_done = summary.done == summary.total && summary.total > 0;
    let (bg, border, color) = if all_done {
        (ACCENT_POS_SOFT, ACCENT_POS_BORDER, ACCENT_POS)
    } else {
        (
            with_alpha(ACCENT_REASONING, 0x18),
            with_alpha(ACCENT_REASONING, 0x38),
            ACCENT_REASONING,
        )
    };
    let label = match expanded {
        Some(true) => format!("{} ▾", summary.count_label()),
        Some(false) => format!("{} ▸", summary.count_label()),
        None => summary.count_label(),
    };
    div()
        .flex_shrink_0()
        .px(px(6.))
        .py(px(1.))
        .rounded(px(4.))
        .bg(rgba(bg))
        .border_1()
        .border_color(rgba(border))
        .font_family(FONT_MONO)
        .text_size(px(9.5))
        .text_color(rgb(color))
        .child(label)
}

fn render_steps_checklist(steps: &[StepItem]) -> impl IntoElement + use<> {
    let mut rows = Vec::with_capacity(steps.len());
    for step in steps {
        let (icon_el, text_color, weight) = match step.status {
            StepStatus::Done => (
                div()
                    .flex_shrink_0()
                    .size(px(14.))
                    .rounded_full()
                    .bg(rgba(ACCENT_POS_SOFT))
                    .border_1()
                    .border_color(rgba(ACCENT_POS_BORDER))
                    .flex()
                    .items_center()
                    .justify_center()
                    .font_family(FONT_ICON)
                    .text_size(px(8.))
                    .text_color(rgb(ACCENT_POS))
                    .child("\u{E73E}")
                    .into_any_element(),
                TEXT_SECONDARY,
                FontWeight::NORMAL,
            ),
            StepStatus::InProgress => (
                div()
                    .flex_shrink_0()
                    .size(px(14.))
                    .rounded_full()
                    .border_1()
                    .border_color(rgb(ACCENT_REASONING))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(div().size(px(6.)).rounded_full().bg(rgb(ACCENT_REASONING)))
                    .into_any_element(),
                TEXT_PRIMARY,
                FontWeight::MEDIUM,
            ),
            StepStatus::Pending => (
                div()
                    .flex_shrink_0()
                    .size(px(14.))
                    .rounded_full()
                    .border_1()
                    .border_color(rgba(BORDER_STRONG))
                    .into_any_element(),
                TEXT_MUTED,
                FontWeight::NORMAL,
            ),
            StepStatus::Skipped => (
                div()
                    .flex_shrink_0()
                    .size(px(14.))
                    .rounded_full()
                    .border_1()
                    .border_color(rgba(BORDER_SUBTLE))
                    .flex()
                    .items_center()
                    .justify_center()
                    .font_family(FONT_MONO)
                    .text_size(px(8.5))
                    .text_color(rgb(TEXT_MUTED))
                    .child("–")
                    .into_any_element(),
                TEXT_MUTED,
                FontWeight::NORMAL,
            ),
            StepStatus::Failed => (
                div()
                    .flex_shrink_0()
                    .size(px(14.))
                    .rounded_full()
                    .bg(rgba(ACCENT_ERR_SOFT))
                    .border_1()
                    .border_color(rgba(ACCENT_ERR_BORDER))
                    .flex()
                    .items_center()
                    .justify_center()
                    .font_family(FONT_ICON)
                    .text_size(px(7.5))
                    .text_color(rgb(ACCENT_ERR))
                    .child("\u{E711}")
                    .into_any_element(),
                ACCENT_ERR,
                FontWeight::NORMAL,
            ),
        };

        rows.push(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .min_w_0()
                .child(icon_el)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(11.5))
                        .font_weight(weight)
                        .text_color(rgb(text_color))
                        .truncate()
                        .child(step.title.clone()),
                ),
        );
    }

    div()
        .bg(rgb(BG_RECESSED))
        .border_1()
        .border_color(rgba(BORDER_SUBTLE))
        .rounded(px(8.))
        .px(px(10.))
        .py(px(8.))
        .flex()
        .flex_col()
        .gap(px(6.))
        .children(rows)
}
