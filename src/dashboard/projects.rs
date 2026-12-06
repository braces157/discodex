use std::cmp::Ordering;

use gpui::{
    Context, FontWeight, IntoElement, ObjectFit, div, img, prelude::*, px, relative, rgb, rgba,
};

use super::{
    Action, Dashboard,
    format::{compact, duration, format_relative_time, money, share_ratio, unknown},
    theme::{
        ACCENT_AMBER, ACCENT_COST, ACCENT_LIME, ACCENT_POS, Assets, BG_ELEVATED, BG_HOVER,
        BG_RECESSED, BG_ROW_HOVER, BG_SURFACE, BORDER_STRONG, BORDER_SUBTLE, FONT_ICON, FONT_MONO,
        TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY, TRACK_BG, provider_display,
    },
};
use crate::usage::ProjectSummary;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectSort {
    Cost,
    Tokens,
    Sessions,
    Recent,
}

pub struct ProjectsViewParams<'a> {
    pub projects: &'a [ProjectSummary],
    pub assets: &'a Assets,
    pub sort: ProjectSort,
    pub now_ms: i64,
}

fn project_tokens(p: &ProjectSummary) -> u64 {
    p.input_tokens
        .unwrap_or(0)
        .saturating_add(p.output_tokens.unwrap_or(0))
}

fn cache_pct(p: &ProjectSummary) -> Option<f64> {
    match (p.cached_input_tokens, p.input_tokens) {
        (Some(c), Some(i)) if i > 0 => Some((c as f64 / i as f64) * 100.0),
        _ => None,
    }
}

pub fn sort_projects(projects: &[ProjectSummary], sort: ProjectSort) -> Vec<&ProjectSummary> {
    let mut list: Vec<&ProjectSummary> = projects.iter().collect();
    list.sort_by(|a, b| match sort {
        ProjectSort::Cost => b
            .estimated_cost_usd
            .unwrap_or(-1.0)
            .partial_cmp(&a.estimated_cost_usd.unwrap_or(-1.0))
            .unwrap_or(Ordering::Equal)
            .then_with(|| project_tokens(b).cmp(&project_tokens(a)))
            .then_with(|| a.project.cmp(&b.project)),
        ProjectSort::Tokens => project_tokens(b)
            .cmp(&project_tokens(a))
            .then_with(|| b.requests.cmp(&a.requests))
            .then_with(|| a.project.cmp(&b.project)),
        ProjectSort::Sessions => b
            .sessions
            .cmp(&a.sessions)
            .then_with(|| b.requests.cmp(&a.requests))
            .then_with(|| a.project.cmp(&b.project)),
        ProjectSort::Recent => b
            .last_seen_ms
            .cmp(&a.last_seen_ms)
            .then_with(|| project_tokens(b).cmp(&project_tokens(a)))
            .then_with(|| a.project.cmp(&b.project)),
    });
    list
}

fn format_project_cost(p: &ProjectSummary) -> (String, u32) {
    match p.estimated_cost_usd {
        Some(cost) => {
            let mut label = money(cost);
            if p.cost_partial {
                label.push('*');
            }
            (label, TEXT_PRIMARY)
        }
        None => ("Unpriced".to_owned(), TEXT_MUTED),
    }
}

pub fn render_projects_view(
    params: ProjectsViewParams<'_>,
    cx: &mut Context<Dashboard>,
) -> impl IntoElement + use<> {
    let sorted = sort_projects(params.projects, params.sort);
    let total_tokens: u64 = sorted.iter().map(|p| project_tokens(p)).sum();
    let total_cost: Option<f64> = sorted
        .iter()
        .filter_map(|p| p.estimated_cost_usd)
        .reduce(|acc, v| acc + v);
    let any_partial = sorted
        .iter()
        .any(|p| p.cost_partial || p.estimated_cost_usd.is_none());
    let total_saved: Option<f64> = sorted
        .iter()
        .filter_map(|p| p.cache_savings_usd)
        .reduce(|acc, v| acc + v);
    let total_sessions: usize = sorted.iter().map(|p| p.sessions).sum();

    let top_project = sorted.first().copied();

    let summary_strip = div()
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
                        .text_size(px(10.5))
                        .text_color(rgb(TEXT_MUTED))
                        .child("Top Project"),
                )
                .child(
                    div()
                        .text_size(px(15.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(TEXT_PRIMARY))
                        .truncate()
                        .child(
                            top_project
                                .map(|p| p.project.clone())
                                .unwrap_or_else(|| "—".to_owned()),
                        ),
                )
                .child(
                    div()
                        .font_family(FONT_MONO)
                        .text_size(px(11.))
                        .text_color(rgb(TEXT_SECONDARY))
                        .truncate()
                        .child(match top_project {
                            Some(p) => {
                                let (c, _) = format_project_cost(p);
                                let share = (share_ratio(project_tokens(p), total_tokens) * 100.0)
                                    .round() as u32;
                                format!("{c} · {} · {share}% share", compact(project_tokens(p)))
                            }
                            None => "No project activity in period".to_owned(),
                        }),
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
                .gap(px(3.))
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(rgb(TEXT_MUTED))
                        .child("Tracked Portfolio"),
                )
                .child(
                    div()
                        .font_family(FONT_MONO)
                        .text_size(px(15.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(ACCENT_COST))
                        .truncate()
                        .child(match total_cost {
                            Some(v) => {
                                if any_partial {
                                    format!("{}*", money(v))
                                } else {
                                    money(v)
                                }
                            }
                            None => "Unpriced".to_owned(),
                        }),
                )
                .child(
                    div()
                        .font_family(FONT_MONO)
                        .text_size(px(11.))
                        .text_color(rgb(TEXT_SECONDARY))
                        .truncate()
                        .child(format!(
                            "{} {} · {} sessions{}",
                            sorted.len(),
                            if sorted.len() == 1 { "repo" } else { "repos" },
                            compact(total_sessions as u64),
                            total_saved
                                .filter(|v| *v > 0.005)
                                .map(|v| format!(" · {} cache saved", money(v)))
                                .unwrap_or_default()
                        )),
                ),
        );

    let sort_pill = |id: &'static str, label: &'static str, target: ProjectSort| {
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
                this.act(Action::ProjectSort(target), cx);
            }))
            .child(label)
    };

    let mut rows = Vec::with_capacity(sorted.len());
    for (idx, project) in sorted.iter().enumerate() {
        let tok = project_tokens(project);
        let share = share_ratio(tok, total_tokens);
        let share_pct = (share * 100.0).round() as u32;
        let (cost_str, cost_color) = format_project_cost(project);
        let cache_note = cache_pct(project)
            .filter(|v| *v > 0.5)
            .map(|v| format!(" · {:.0}% cache", v))
            .unwrap_or_default();
        let time_note = project
            .task_time_ms
            .filter(|ms| *ms > 0)
            .map(|ms| format!(" · {}", duration(ms)))
            .unwrap_or_default();
        let recency = if project.last_seen_ms > 0 {
            format_relative_time(project.last_seen_ms, params.now_ms)
        } else {
            "Undated".to_owned()
        };
        let sess_word = if project.sessions == 1 {
            "session"
        } else {
            "sessions"
        };
        let meta = format!(
            "{} {sess_word} · {} calls · {}{cache_note}{time_note}",
            project.sessions,
            compact(project.requests),
            compact(tok),
        );

        let mut provider_icons = Vec::new();
        for slug in project.providers.iter().take(4) {
            if let Some(icon) = params.assets.provider_icon(slug) {
                provider_icons.push(
                    img(icon)
                        .size(px(14.))
                        .rounded(px(3.))
                        .object_fit(ObjectFit::Contain)
                        .into_any_element(),
                );
            } else {
                let letter = provider_display(slug)
                    .chars()
                    .next()
                    .unwrap_or('?')
                    .to_uppercase()
                    .to_string();
                provider_icons.push(
                    div()
                        .size(px(14.))
                        .rounded(px(3.))
                        .bg(rgb(BG_ELEVATED))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(9.))
                        .text_color(rgb(TEXT_SECONDARY))
                        .child(letter)
                        .into_any_element(),
                );
            }
        }
        let extra_providers = project.providers.len().saturating_sub(4);
        let project_name = project.project.clone();
        let is_unassigned = project_name == "Unassigned";
        let top_model = unknown(&project.top_model);

        rows.push(
            div()
                .id(("project-row", idx))
                .relative()
                .overflow_hidden()
                .border_t_1()
                .border_color(rgba(BORDER_SUBTLE))
                .px(px(12.))
                .py(px(10.))
                .cursor_pointer()
                .hover(|s| s.bg(rgba(BG_ROW_HOVER)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.act(Action::DrillProject(project_name.clone()), cx);
                }))
                .child(
                    // Subtle proportional share backdrop bar
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left_0()
                        .w(relative(share.clamp(0.0, 1.0)))
                        .bg(rgba((TRACK_BG & 0xFFFF_FF00) | 0x55)),
                )
                .child(
                    div()
                        .relative()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(4.))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(7.))
                                        .min_w_0()
                                        .child(
                                            div()
                                                .font_family(FONT_ICON)
                                                .text_size(px(12.))
                                                .text_color(rgb(if is_unassigned {
                                                    ACCENT_AMBER
                                                } else {
                                                    ACCENT_LIME
                                                }))
                                                .child("\u{E8B7}"),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(12.5))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(rgb(if is_unassigned {
                                                    TEXT_SECONDARY
                                                } else {
                                                    TEXT_PRIMARY
                                                }))
                                                .truncate()
                                                .child(project.project.clone()),
                                        )
                                        .child(
                                            div()
                                                .flex_shrink_0()
                                                .px(px(5.5))
                                                .py(px(1.5))
                                                .rounded(px(4.))
                                                .bg(rgb(BG_ELEVATED))
                                                .font_family(FONT_MONO)
                                                .text_size(px(9.5))
                                                .text_color(rgb(TEXT_SECONDARY))
                                                .child(top_model),
                                        )
                                        .child(
                                            div()
                                                .flex_shrink_0()
                                                .flex()
                                                .items_center()
                                                .gap(px(3.))
                                                .children(provider_icons)
                                                .when(extra_providers > 0, |d| {
                                                    d.child(
                                                        div()
                                                            .font_family(FONT_MONO)
                                                            .text_size(px(9.5))
                                                            .text_color(rgb(TEXT_MUTED))
                                                            .child(format!("+{extra_providers}")),
                                                    )
                                                }),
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
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .gap(px(10.))
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .items_end()
                                        .gap(px(2.))
                                        .child(
                                            div()
                                                .font_family(FONT_MONO)
                                                .text_size(px(12.5))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(rgb(cost_color))
                                                .child(cost_str),
                                        )
                                        .child(
                                            div()
                                                .font_family(FONT_MONO)
                                                .text_size(px(10.))
                                                .text_color(rgb(
                                                    if project
                                                        .cache_savings_usd
                                                        .is_some_and(|v| v > 0.01)
                                                    {
                                                        ACCENT_POS
                                                    } else {
                                                        TEXT_MUTED
                                                    },
                                                ))
                                                .child(format!("{share_pct}% · {recency}")),
                                        ),
                                )
                                .child(
                                    div()
                                        .font_family(FONT_ICON)
                                        .text_size(px(10.))
                                        .text_color(rgb(TEXT_MUTED))
                                        .child("\u{E76C}"),
                                ),
                        ),
                ),
        );
    }

    let table_card = div()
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
                                .child("Projects"),
                        )
                        .child(
                            div()
                                .font_family(FONT_MONO)
                                .text_size(px(10.5))
                                .text_color(rgb(TEXT_MUTED))
                                .child(format!("{} · worktrees rolled up", sorted.len())),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(2.))
                        .child(sort_pill("proj-sort-cost", "Cost", ProjectSort::Cost))
                        .child(sort_pill("proj-sort-tokens", "Tokens", ProjectSort::Tokens))
                        .child(sort_pill(
                            "proj-sort-sessions",
                            "Sessions",
                            ProjectSort::Sessions,
                        ))
                        .child(sort_pill("proj-sort-recent", "Recent", ProjectSort::Recent)),
                ),
        )
        .children(rows);

    div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .child(summary_strip)
        .child(table_card)
}
