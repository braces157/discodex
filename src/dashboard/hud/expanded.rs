use super::{
    COLOR_INPUT, COLOR_INPUT_TEXT, COLOR_RUN, COLOR_WAITING, HUD_BG, HUD_DIVIDER,
    HUD_MAX_VISIBLE_AGENTS, HUD_PILL_BG, HUD_PILL_HOVER, HUD_STEPS_BG, HUD_TEXT_MUTED,
    HUD_TEXT_PRIMARY, HUD_TEXT_SECONDARY, HudAgentRow, HudKind, HudView,
    indicators::{render_state_indicator, render_step_progress_ring},
};
use crate::dashboard::{
    format::format_relative_time,
    theme::{FONT_ICON, provider_display, with_alpha},
    window::show_workbench,
};
use crate::{
    events::{StepItem, StepStatus, StepSummary},
    live_agents::format_duration_short,
};
use gpui::{
    AnyElement, Context, FontWeight, IntoElement, MouseButton, ObjectFit, div, img, prelude::*, px,
    rgb, rgba,
};

fn row_list() -> gpui::Div {
    div()
        .w_full()
        .flex_shrink_0()
        .px(px(6.))
        .py(px(4.))
        .flex()
        .flex_col()
        .gap(px(2.))
}

impl HudView {
    pub(super) fn render_expanded_contents(
        &self,
        t_secs: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let header = self.render_header(cx);
        let (body, pinned_footer) = if !self.rows.is_empty() {
            let mut rows_col = row_list();
            for (idx, row) in self.rows.iter().take(HUD_MAX_VISIBLE_AGENTS).enumerate() {
                rows_col = rows_col.child(self.render_agent_row(idx, row, t_secs, cx));
            }

            (rows_col.into_any_element(), None)
        } else if !self.recent_history.is_empty() {
            (self.render_recent(cx), Some(self.render_recent_footer(cx)))
        } else {
            (self.render_idle(cx), None)
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .child(
                div()
                    .id("hud-expanded-body")
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(body),
            )
            .when_some(pinned_footer, |d, footer| d.child(footer))
    }

    fn render_header(&self, cx: &mut Context<Self>) -> gpui::Div {
        let working_count = self
            .rows
            .iter()
            .filter(|r| {
                r.kind != HudKind::Done && r.kind != HudKind::Idle && r.kind != HudKind::Waiting
            })
            .count();
        let passive_waiting_count = self
            .rows
            .iter()
            .filter(|r| r.kind == HudKind::Waiting)
            .count();
        let waiting_count = self
            .rows
            .iter()
            .filter(|r| r.kind == HudKind::Input)
            .count();
        let header_title = if working_count == 1 {
            "1 agent working".to_string()
        } else if working_count > 1 {
            format!("{working_count} agents working")
        } else if passive_waiting_count == 1 {
            "1 agent waiting".to_string()
        } else if passive_waiting_count > 1 {
            format!("{passive_waiting_count} agents waiting")
        } else if !self.rows.is_empty() {
            "Recently finished".to_string()
        } else if !self.recent_history.is_empty() {
            "Recent history".to_string()
        } else {
            "No active agents".to_string()
        };

        let header_sub: Option<(String, u32)> = if waiting_count > 0 {
            Some((format!("{waiting_count} waiting on you"), COLOR_INPUT_TEXT))
        } else if working_count > 0 && passive_waiting_count > 0 {
            Some((format!("{passive_waiting_count} waiting"), COLOR_WAITING))
        } else if self.rows.is_empty() && !self.recent_history.is_empty() {
            Some(("No active runs".to_string(), HUD_TEXT_MUTED))
        } else {
            None
        };

        div()
            .w_full()
            .flex_shrink_0()
            .pl(px(16.))
            .pr(px(14.))
            .pt(px(if self.pet.is_some() { 5. } else { 10. }))
            .pb(px(if self.pet.is_some() { 5. } else { 9. }))
            .border_b_1()
            .border_color(rgba(HUD_DIVIDER))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.))
            .children(self.render_pet(35.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .child(
                        div()
                            .text_size(px(14.))
                            .line_height(px(18.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(HUD_TEXT_PRIMARY))
                            .truncate()
                            .child(header_title),
                    )
                    .when_some(header_sub, |d, (sub_text, sub_color)| {
                        d.child(
                            div()
                                .text_size(px(12.))
                                .line_height(px(15.))
                                .font_weight(if sub_color == HUD_TEXT_MUTED {
                                    FontWeight::NORMAL
                                } else {
                                    FontWeight::MEDIUM
                                })
                                .text_color(rgb(sub_color))
                                .truncate()
                                .child(sub_text),
                        )
                    }),
            )
            .child(self.header_actions(cx))
    }

    fn open_workbench(
        &mut self,
        _: &gpui::MouseDownEvent,
        _: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        let _ = show_workbench();
        self.begin_tuck(cx);
    }

    fn header_actions(&self, cx: &mut Context<Self>) -> gpui::Div {
        let theme = self.theme;
        div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(
                div()
                    .id("hud-open-discodex")
                    .h(px(26.))
                    .px(px(12.))
                    .rounded_full()
                    .bg(rgb(theme.tint(HUD_PILL_BG, 16)))
                    .flex()
                    .items_center()
                    .justify_center()
                    .hover(move |s| s.bg(rgb(theme.tint(HUD_PILL_HOVER, 21))))
                    .cursor_pointer()
                    .pb(px(1.))
                    .text_size(px(12.))
                    .line_height(px(14.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(theme.accent))
                    .child("Open")
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::open_workbench)),
            )
            .child(
                div()
                    .id("hud-collapse")
                    .size(px(26.))
                    .rounded_full()
                    .bg(rgb(HUD_PILL_BG))
                    .flex()
                    .items_center()
                    .justify_center()
                    .hover(|s| s.bg(rgb(HUD_PILL_HOVER)).text_color(rgb(HUD_TEXT_PRIMARY)))
                    .cursor_pointer()
                    .font_family(FONT_ICON)
                    .text_size(px(9.5))
                    .text_color(rgb(HUD_TEXT_SECONDARY))
                    .child("\u{E70E}")
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|view, _, _, cx| {
                            cx.stop_propagation();
                            view.collapse(cx);
                        }),
                    ),
            )
    }

    fn render_recent(&self, cx: &mut Context<Self>) -> AnyElement {
        let now_ms = crate::now_ms();
        let mut hist_col = row_list();
        for (idx, item) in self.recent_history.iter().take(3).enumerate() {
            let rel = format_relative_time(item.last_seen_ms, now_ms);
            let meta_line = if item.subline.is_empty() {
                item.provider_name.clone()
            } else {
                format!("{} · {}", item.provider_name, item.subline)
            };

            hist_col = hist_col.child(
                self.provider_row(
                    ("hud-recent-row", idx),
                    &item.provider_slug,
                    &item.provider_name,
                    &item.project,
                    cx,
                )
                .child(project_label(&item.project, meta_line, HUD_TEXT_SECONDARY))
                .child(
                    div()
                        .flex_shrink_0()
                        .pt(px(1.))
                        .text_size(px(12.))
                        .text_color(rgb(HUD_TEXT_MUTED))
                        .child(rel),
                ),
            );
        }
        hist_col.into_any_element()
    }

    fn render_recent_footer(&self, cx: &mut Context<Self>) -> AnyElement {
        let spend_text = self
            .today_cost_usd
            .filter(|c| *c > 0.0)
            .map(|c| format!("Today's spend ${c:.2}"))
            .unwrap_or_else(|| "Watching 23 local harnesses".to_string());
        div()
            .w_full()
            .flex_shrink_0()
            .px(px(16.))
            .py(px(9.))
            .border_t_1()
            .border_color(rgba(HUD_DIVIDER))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.))
            .child(
                div()
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .text_color(rgb(HUD_TEXT_MUTED))
                    .child(spend_text),
            )
            .child(
                div()
                    .id("hud-recent-open")
                    .cursor_pointer()
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(HUD_TEXT_SECONDARY))
                    .hover(|s| s.text_color(rgb(HUD_TEXT_PRIMARY)))
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::open_workbench))
                    .child("Open Discodex"),
            )
            .into_any_element()
    }

    fn render_idle(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let spend = self
            .today_cost_usd
            .filter(|c| *c > 0.0)
            .map(|c| format!("Today's spend · ${c:.2} across 23 harnesses"))
            .unwrap_or_else(|| "Watching all 23 local AI harnesses".to_string());
        div()
            .w_full()
            .flex_shrink_0()
            .px(px(18.))
            .py(px(14.))
            .flex()
            .flex_col()
            .items_center()
            .child(
                img(self.assets.hud_brand_icon())
                    .size(px(34.))
                    .rounded(px(9.))
                    .object_fit(ObjectFit::Contain),
            )
            .child(
                div()
                    .mt(px(10.))
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(HUD_TEXT_PRIMARY))
                    .child("All quiet"),
            )
            .child(
                div()
                    .mt(px(3.))
                    .text_size(px(12.))
                    .text_color(rgb(HUD_TEXT_SECONDARY))
                    .child(spend),
            )
            .child(
                div()
                    .id("hud-idle-card")
                    .mt(px(13.))
                    .w_full()
                    .h(px(36.))
                    .rounded_full()
                    .bg(rgb(theme.accent))
                    .hover(move |s| s.bg(rgb(theme.tint(0xFFFFFF, 80))))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(HUD_BG))
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::open_workbench))
                    .child("Open Discodex"),
            )
            .into_any_element()
    }

    fn provider_row(
        &self,
        id: (&'static str, usize),
        slug: &str,
        provider: &str,
        project: &str,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let theme = self.theme;
        let icon = self.assets.hud_provider_icon(slug);
        let fallback_letter = provider
            .chars()
            .next()
            .unwrap_or('?')
            .to_uppercase()
            .to_string();
        let focus_slug = slug.to_owned();
        let focus_project = project.to_owned();
        div()
            .id(id)
            .w_full()
            .px(px(10.))
            .py(px(8.))
            .rounded(px(14.))
            .hover(move |s| s.bg(rgba(with_alpha(theme.accent, 16))))
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, _, _, cx| {
                    cx.stop_propagation();
                    let slug = focus_slug.clone();
                    let project = focus_project.clone();
                    cx.foreground_executor()
                        .spawn(async move {
                            if !crate::foreground::focus_provider_window(&slug, &project) {
                                let _ = show_workbench();
                            }
                        })
                        .detach();
                    view.begin_tuck(cx);
                }),
            )
            .flex()
            .items_start()
            .gap(px(11.))
            .child(match icon {
                Some(src) => img(src)
                    .size(px(34.))
                    .flex_shrink_0()
                    .rounded(px(9.))
                    .object_fit(ObjectFit::Contain)
                    .into_any_element(),
                None => div()
                    .size(px(34.))
                    .flex_shrink_0()
                    .rounded(px(9.))
                    .bg(rgb(HUD_PILL_BG))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(HUD_TEXT_PRIMARY))
                    .child(fallback_letter)
                    .into_any_element(),
            })
    }

    fn render_agent_row(
        &self,
        idx: usize,
        row: &HudAgentRow,
        t_secs: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let meta_line = match row.kind {
            HudKind::Input => {
                if row.subline.is_empty() {
                    format!("Needs input · {}", row.provider_name)
                } else {
                    format!("Needs input · {}", row.subline)
                }
            }
            HudKind::Done => row.subline.clone(),
            _ => {
                if row.subline.is_empty() {
                    format!("{} · {}", row.provider_name, row.kind.status_label())
                } else {
                    format!("{} · {}", row.provider_name, row.subline)
                }
            }
        };
        let meta_color = if row.kind == HudKind::Input {
            COLOR_INPUT_TEXT
        } else {
            HUD_TEXT_SECONDARY
        };

        let main_line = self
            .provider_row(
                ("hud-agent-row", idx),
                &row.provider_slug,
                &provider_display(&row.provider_slug),
                &row.project,
                cx,
            )
            .child(project_label(&row.project, meta_line, meta_color))
            .child(
                div()
                    .flex_shrink_0()
                    .pt(px(1.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(render_state_indicator(row.kind, t_secs))
                    .child(
                        div()
                            .pb(px(1.))
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .text_color(rgb(HUD_TEXT_MUTED))
                            .child(format_duration_short(row.elapsed_ms)),
                    ),
            );

        div()
            .w_full()
            .flex()
            .flex_col()
            .child(main_line)
            .children(self.render_steps(idx, row, cx))
    }

    fn render_steps(
        &self,
        idx: usize,
        row: &HudAgentRow,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Div> {
        let theme = self.theme;
        let summary = StepSummary::from_steps(&row.steps)?;
        let steps_open = self.expanded_steps.contains(&row.id);
        let row_id = row.id.clone();
        let ratio = if summary.total > 0 {
            summary.done as f32 / summary.total as f32
        } else {
            0.0
        };
        let chevron = if steps_open { "\u{E70E}" } else { "\u{E70D}" };
        let count_text = format!("{} of {} steps", summary.done, summary.total);

        let mut block = div()
            .pl(px(55.))
            .pr(px(10.))
            .pb(px(6.))
            .flex()
            .flex_col()
            .items_start()
            .gap(px(6.))
            .child(
                div()
                    .id(("hud-steps-toggle", idx))
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .pl(px(9.))
                    .pr(px(11.))
                    .py(px(4.5))
                    .rounded_full()
                    .bg(rgb(HUD_PILL_BG))
                    .hover(|s| s.bg(rgb(HUD_PILL_HOVER)).text_color(rgb(HUD_TEXT_PRIMARY)))
                    .cursor_pointer()
                    .child(render_step_progress_ring(
                        ratio,
                        summary.done == summary.total,
                    ))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(HUD_TEXT_SECONDARY))
                            .child(count_text),
                    )
                    .child(
                        div()
                            .font_family(FONT_ICON)
                            .text_size(px(9.))
                            .text_color(rgb(HUD_TEXT_MUTED))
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
                .px(px(11.))
                .py(px(8.))
                .rounded(px(12.))
                .bg(rgb(theme.tint(HUD_STEPS_BG, 5)))
                .flex()
                .flex_col()
                .gap(px(6.));

            for step in &row.steps {
                list = list.child(render_step_item(step));
            }
            block = block.child(list);
        }

        Some(block)
    }
}

fn project_label(project: &str, meta_line: String, meta_color: u32) -> gpui::Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(1.5))
        .child(
            div()
                .text_size(px(13.5))
                .line_height(px(17.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(HUD_TEXT_PRIMARY))
                .truncate()
                .child(project.to_owned()),
        )
        .child(
            div()
                .text_size(px(12.))
                .line_height(px(16.))
                .text_color(rgb(meta_color))
                .truncate()
                .child(meta_line),
        )
}

fn render_step_item(step: &StepItem) -> impl IntoElement {
    let (badge, text_color, weight) = match step.status {
        StepStatus::Done => (
            div()
                .size(px(15.))
                .flex_shrink_0()
                .rounded_full()
                .bg(rgba(with_alpha(COLOR_RUN, 0x28)))
                .flex()
                .items_center()
                .justify_center()
                .font_family(FONT_ICON)
                .text_size(px(8.5))
                .text_color(rgb(COLOR_RUN))
                .child("\u{E73E}")
                .into_any_element(),
            HUD_TEXT_SECONDARY,
            FontWeight::NORMAL,
        ),
        StepStatus::InProgress => (
            div()
                .size(px(15.))
                .flex_shrink_0()
                .rounded_full()
                .border_1()
                .border_color(rgb(COLOR_INPUT))
                .flex()
                .items_center()
                .justify_center()
                .child(div().size(px(5.)).rounded_full().bg(rgb(COLOR_INPUT)))
                .into_any_element(),
            HUD_TEXT_PRIMARY,
            FontWeight::MEDIUM,
        ),
        StepStatus::Pending => (
            div()
                .size(px(15.))
                .flex_shrink_0()
                .rounded_full()
                .border_1()
                .border_color(rgba(0xFFFFFF2A))
                .into_any_element(),
            HUD_TEXT_MUTED,
            FontWeight::NORMAL,
        ),
        StepStatus::Skipped => (
            div()
                .size(px(15.))
                .flex_shrink_0()
                .rounded_full()
                .border_1()
                .border_color(rgba(0xFFFFFF22))
                .flex()
                .items_center()
                .justify_center()
                .child(div().w(px(6.)).h(px(1.)).bg(rgb(HUD_TEXT_MUTED)))
                .into_any_element(),
            HUD_TEXT_MUTED,
            FontWeight::NORMAL,
        ),
        StepStatus::Failed => (
            div()
                .size(px(15.))
                .flex_shrink_0()
                .rounded_full()
                .border_1()
                .border_color(rgb(0xF87171))
                .flex()
                .items_center()
                .justify_center()
                .child(div().size(px(5.)).rounded_full().bg(rgb(0xF87171)))
                .into_any_element(),
            0xFCA5A5,
            FontWeight::MEDIUM,
        ),
    };

    div()
        .w_full()
        .flex()
        .items_center()
        .gap(px(9.))
        .child(badge)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(12.5))
                .line_height(px(17.))
                .font_weight(weight)
                .text_color(rgb(text_color))
                .truncate()
                .child(step.title.clone()),
        )
}
