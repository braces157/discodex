//! Projects: a city of projects, and a searchable list of their sessions.
use gpui::{
    AnyElement, Div, FontWeight, IntoElement, Window, canvas, div, prelude::*, px, relative, rgb,
    rgba,
};

use super::{
    Dashboard,
    city::{City, LOTS, Lot},
    format::{amount, compact, count_of, elide, format_relative_time, model_name, work_time},
    model::{ProjectRow, UsageView, session_amount, session_matches},
    pixels::{digits, digits_width},
    ui::{
        BODY, Cx, HOVER, INK, INK2, INK3, LINE, OneLine, RAISED, RUN, SMALL, chevron, figure, icon,
        logo, note, press, segments, swatch, text_button,
    },
};
use crate::{hud_pet::Animation, usage::SessionSummary};

const FEW_PROJECTS: usize = 12;
const FEW_SESSIONS: usize = 8;
const HOUR: i64 = 3_600_000;
const PET_ZOOM: f32 = 0.9;
/// Empty rows above the pet's head in its idle art.
const PET_HEADROOM: f32 = 8.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    Biggest,
    Recent,
}

/// Labels and values in a wrapping row.
pub(super) fn facts(items: Vec<(&'static str, String)>) -> Div {
    let mut row = div().flex().flex_wrap().gap_x(px(26.)).gap_y(px(8.));
    for (label, value) in items {
        row = row.child(
            div()
                .text_size(px(SMALL))
                .line_height(px(18.))
                .child(div().text_color(rgb(INK3)).child(label))
                .child(div().text_color(rgb(INK)).child(value)),
        );
    }
    row
}

pub(super) fn count_or_unknown(value: Option<u64>) -> String {
    value.map_or_else(|| "Unknown".to_owned(), |count| compact(count as f64))
}

fn session_facts(session: &SessionSummary) -> Div {
    let mut items = vec![
        ("Input", count_or_unknown(session.input_tokens)),
        ("From cache", count_or_unknown(session.cached_input_tokens)),
        ("Output", count_or_unknown(session.output_tokens)),
        ("Reasoning", count_or_unknown(session.reasoning_tokens)),
        ("Requests", compact(session.requests as f64)),
        (
            "Agent time",
            session.task_time_ms.map_or("Unknown".into(), work_time),
        ),
    ];
    if !session.effort.is_empty() {
        items.push(("Effort", session.effort.clone()));
    }
    if session.models.len() > 1 {
        items.push(("Models", session.models.join(", ")));
    }
    facts(items)
}

impl Dashboard {
    pub(super) fn projects_page(
        &mut self,
        room: f32,
        window: &mut Window,
        cx: &mut Cx<'_>,
    ) -> AnyElement {
        let Some(view) = self.usage_view(room) else {
            return self.waiting_page(window, cx);
        };
        let page = div().flex().flex_col().child(self.period_and_metric(cx));
        if view.projects.is_empty() {
            return page.child(self.waiting_page(window, cx)).into_any_element();
        }
        let query = self.search.read(cx).text().trim().to_lowercase();
        let biggest = view.projects_by(self.metric);
        let selected = biggest
            .iter()
            .position(|project| self.project.as_ref() == Some(&project.name))
            .unwrap_or(0);
        page.child(self.town(&view, &biggest, selected, &query, room, window, cx))
            .child(self.color_key(&view))
            .child(self.project_list(&view, &biggest, &query, cx))
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn town(
        &self,
        view: &UsageView,
        projects: &[&ProjectRow],
        selected: usize,
        query: &str,
        room: f32,
        window: &Window,
        cx: &mut Cx<'_>,
    ) -> AnyElement {
        let metric = self.metric;
        let now = crate::now_ms();
        let shown = &projects[..projects.len().min(LOTS)];
        let companion = self.companion();
        let lots = shown
            .iter()
            .map(|project| {
                let age = now - project.last_seen_ms;
                Lot {
                    by_agent: project
                        .by_agent
                        .iter()
                        .map(|part| part.get(metric))
                        .collect(),
                    lit: if age < HOUR {
                        0.75
                    } else if age < 24 * HOUR {
                        0.4
                    } else {
                        0.12
                    },
                    active: self.live.active.iter().any(|a| a.project == project.name),
                    seed: project.name.bytes().map(usize::from).sum(),
                }
            })
            .collect();
        let city = City::new(lots, room, if companion.is_some() { 74. } else { 46. });
        let strength: Vec<f32> = shown
            .iter()
            .enumerate()
            .map(|(index, project)| {
                if !project.matches(query) {
                    0.14
                } else if self.hovered_project.is_some_and(|hovered| hovered != index) {
                    0.5
                } else {
                    1.
                }
            })
            .collect();

        let mut overlay = Vec::new();
        for (index, (project, tower)) in shown.iter().zip(&city.towers).enumerate() {
            let name = project.name.clone();
            let top = tower.roof - city.half_depth;
            let hit = div()
                .id(("tower", index))
                .absolute()
                .left(px(tower.x - city.half_width))
                .top(px(top))
                .w(px(city.half_width * 2.))
                .h(px(tower.ground + city.half_depth - top))
                .rounded(px(4.))
                .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                    if *over {
                        this.hovered_project = Some(index);
                    } else if this.hovered_project == Some(index) {
                        this.hovered_project = None;
                    }
                    cx.notify();
                }));
            overlay.push(
                press(hit, cx, move |this, _| this.project = Some(name.clone())).into_any_element(),
            );
        }
        for (index, (project, tower)) in shown.iter().zip(&city.towers).enumerate() {
            let strength = strength[index];
            let pet = companion.filter(|_| index == selected);
            let mut sign_bottom = tower.roof - city.half_depth - 4.;
            if let Some(pet) = pet {
                let size = self.sprite_size(PET_ZOOM, window);
                let top = tower.roof + 3. - size.standing(Animation::Idle);
                sign_bottom = top + PET_HEADROOM * size.unit;
                overlay.push(
                    div()
                        .absolute()
                        .left(px(tower.x - size.width / 2.))
                        .top(px(top))
                        .opacity(strength)
                        .child(self.sprite(pet, Animation::Idle, PET_ZOOM, true, window))
                        .into_any_element(),
                );
            } else if tower.active {
                let mast = |w: f32, h: f32, top: f32, color: u32| {
                    div()
                        .absolute()
                        .left(px(tower.x - w / 2.))
                        .top(px(tower.roof - top))
                        .w(px(w))
                        .h(px(h))
                        .opacity(strength)
                        .bg(rgb(color))
                };
                overlay.push(mast(3., 14., 14., 0x777784).into_any_element());
                overlay.push(mast(7., 7., 20., RUN).into_any_element());
                sign_bottom = sign_bottom.min(tower.roof - 23.);
            }
            const SIGN: f32 = 34.;
            let letters = ((city.lot * 1.2 - 14.) / 7.2) as usize;
            overlay.push(
                div()
                    .absolute()
                    .left(px(tower.x - 80.))
                    .w(px(160.))
                    .top(px((sign_bottom - SIGN).max(0.)))
                    .flex()
                    .justify_center()
                    .opacity(strength)
                    .child(
                        div()
                            .px(px(7.))
                            .py(px(1.))
                            .rounded(px(4.))
                            .bg(rgba(0x0E0E11DC))
                            .flex()
                            .flex_col()
                            .items_center()
                            .text_size(px(SMALL))
                            .line_height(px(16.))
                            .child(
                                div()
                                    .whitespace_nowrap()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(elide(&project.name, letters)),
                            )
                            .child(div().text_size(px(12.)).text_color(rgb(INK2)).child(amount(
                                metric,
                                project.total.get(metric),
                                0,
                            ))),
                    )
                    .into_any_element(),
            );
        }

        let height = city.height;
        let accent = self.theme().accent;
        let agents = view.agents.clone();
        let picture = div()
            .relative()
            .w(px(room))
            .h(px(height))
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, (), window, _| {
                        city.paint(bounds, &agents, accent, selected, &strength, window);
                    },
                )
                .absolute()
                .size_full(),
            )
            .children(overlay);
        let wide = room >= 600.;
        let details = self.project_details(view, projects[selected], wide, now);
        div()
            .relative()
            .mt(px(8.))
            .child(picture)
            .child(if wide {
                details.absolute().right_0().top(px(12.)).w(px(190.))
            } else {
                details.mt(px(6.))
            })
            .into_any_element()
    }

    fn project_details(&self, view: &UsageView, project: &ProjectRow, wide: bool, now: i64) -> Div {
        let metric = self.metric;
        let value = project.total.get(metric);
        let total = view.total.get(metric).max(f64::MIN_POSITIVE);
        let text = match metric {
            super::model::Metric::Cost => {
                super::format::dollars(value, if value >= 100. { 0 } else { 2 })
            }
            super::model::Metric::Tokens => compact(value),
        };
        let unit = (170. / digits_width(&text).max(1) as f32)
            .floor()
            .clamp(2., 5.);
        let rows = [
            ("Share", format!("{:.0}%", value / total * 100.)),
            ("Sessions", project.sessions.len().to_string()),
            (
                "Agent time",
                if project.task_ms > 0 {
                    work_time(project.task_ms)
                } else {
                    "Unknown".into()
                },
            ),
            (
                "Last active",
                format_relative_time(project.last_seen_ms, now),
            ),
        ];
        let mut list = div().mt(px(8.)).flex().flex_wrap().justify_between();
        for (label, value) in rows {
            list = list.child(
                div()
                    .w(if wide { relative(1.) } else { relative(0.46) })
                    .py(px(4.))
                    .flex()
                    .justify_between()
                    .gap(px(8.))
                    .text_size(px(13.))
                    .line_height(px(19.))
                    .child(div().text_color(rgb(INK2)).child(label))
                    .child(value),
            );
        }
        div()
            .child(
                div()
                    .text_size(px(17.))
                    .line_height(px(24.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .one_line()
                    .child(project.name.clone()),
            )
            .child(
                div()
                    .mt(px(8.))
                    .child(digits(&text, unit, self.theme().accent)),
            )
            .child(list)
    }

    fn color_key(&self, view: &UsageView) -> impl IntoElement + use<> {
        let used = view
            .agents
            .list
            .iter()
            .enumerate()
            .filter(|(index, _)| view.by_agent[*index].get(self.metric) > 0.)
            .map(|(_, agent)| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(swatch(agent.color))
                    .child(agent.name.clone())
            });
        div()
            .mt(px(14.))
            .flex()
            .flex_wrap()
            .justify_center()
            .gap_x(px(16.))
            .gap_y(px(5.))
            .text_size(px(SMALL))
            .line_height(px(18.))
            .text_color(rgb(INK2))
            .children(used)
            .child(
                div()
                    .w_full()
                    .flex()
                    .justify_center()
                    .text_color(rgb(INK3))
                    .child("Lit windows mean recent work."),
            )
    }

    fn project_list(
        &self,
        view: &UsageView,
        biggest: &[&ProjectRow],
        query: &str,
        cx: &mut Cx<'_>,
    ) -> impl IntoElement + use<> {
        let metric = self.metric;
        let now = crate::now_ms();
        let largest = biggest
            .first()
            .map_or(0., |project| project.total.get(metric))
            .max(f64::MIN_POSITIVE);
        let mut found: Vec<&ProjectRow> = biggest
            .iter()
            .copied()
            .filter(|project| project.matches(query))
            .collect();
        if self.order == Order::Recent {
            found.sort_by_key(|project| std::cmp::Reverse(project.last_seen_ms));
        }
        let shown = if self.all_projects || !query.is_empty() {
            found.len()
        } else {
            FEW_PROJECTS
        };
        let mut list = div().mt(px(8.)).flex().flex_col();
        for (index, project) in found.iter().take(shown).enumerate() {
            let by_name = project.name.to_lowercase().contains(query);
            let open = self.open_projects.contains(&project.name) || !by_name;
            let share = (project.total.get(metric) / largest) as f32;
            let mut mix = div()
                .mt(px(6.))
                .h(px(7.))
                .w(relative(share.max(0.03)))
                .flex()
                .gap(px(2.));
            for (agent, part) in view.agents.list.iter().zip(&project.by_agent) {
                let part = part.get(metric);
                if part > 0. {
                    let width = (part / project.total.get(metric)) as f32;
                    mix = mix.child(
                        div()
                            .h_full()
                            .w(relative(width))
                            .min_w(px(2.))
                            .rounded(px(1.5))
                            .bg(rgb(agent.color)),
                    );
                }
            }
            let name = project.name.clone();
            let row = div()
                .id(("project", index))
                .px(px(5.))
                .py(px(9.))
                .rounded(px(7.))
                .flex()
                .items_center()
                .gap(px(13.))
                .when(open, |row| row.bg(rgba(0xFFFFFF08)))
                .hover(|style| style.bg(rgba(HOVER)))
                .child(
                    div()
                        .w(px(20.))
                        .flex_none()
                        .flex()
                        .justify_end()
                        .text_size(px(13.))
                        .text_color(rgb(INK3))
                        .child((index + 1).to_string()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .flex()
                                .items_baseline()
                                .gap(px(8.))
                                .text_size(px(14.))
                                .line_height(px(20.))
                                .child(
                                    div()
                                        .min_w_0()
                                        .one_line()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(project.name.clone()),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .text_size(px(SMALL))
                                        .text_color(rgb(INK3))
                                        .child(format!(
                                            "{}, {}",
                                            count_of(project.sessions.len(), "session", "sessions"),
                                            format_relative_time(project.last_seen_ms, now)
                                                .to_lowercase()
                                        )),
                                ),
                        )
                        .child(mix),
                )
                .child(div().flex_none().text_size(px(14.)).child(amount(
                    metric,
                    project.total.get(metric),
                    2,
                )))
                .child(chevron(open));
            list = list.child(
                div()
                    .border_t_1()
                    .border_color(rgba(LINE))
                    .child(press(row, cx, move |this, _| {
                        if !this.open_projects.remove(&name) {
                            this.open_projects.insert(name.clone());
                        }
                        this.project = Some(name.clone());
                    }))
                    .when(open, |item| {
                        let query = if by_name { "" } else { query };
                        item.child(self.sessions(index, project, query, now, cx))
                    }),
            );
        }
        let nothing = found.is_empty().then(|| {
            div()
                .py(px(34.))
                .flex()
                .justify_center()
                .child(note(format!("Nothing matches “{query}”.")))
        });
        let more = (found.len() > FEW_PROJECTS && query.is_empty()).then(|| {
            let label = if self.all_projects {
                "Show fewer".to_owned()
            } else {
                format!("Show all {} projects", found.len())
            };
            div().mt(px(8.)).flex().child(
                text_button("more-projects", label, cx, |this, _| {
                    this.all_projects = !this.all_projects;
                })
                .ml(px(-6.)),
            )
        });
        div()
            .mt(px(24.))
            .child(figure(count_of(view.projects.len(), "project", "projects")))
            .child(
                div()
                    .mt(px(12.))
                    .flex()
                    .flex_wrap()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(220.))
                            .h(px(36.))
                            .px(px(12.))
                            .rounded(px(9.))
                            .bg(rgb(RAISED))
                            .flex()
                            .items_center()
                            .gap(px(9.))
                            .text_size(px(BODY))
                            .child(icon("\u{E721}", 13., INK3))
                            .child(self.search.clone()),
                    )
                    .child(segments(
                        "order",
                        &[(Order::Biggest, "Biggest"), (Order::Recent, "Most recent")],
                        self.order,
                        cx,
                        |this, order, _| this.order = order,
                    )),
            )
            .child(list)
            .children(nothing)
            .children(more)
    }

    fn sessions(
        &self,
        row: usize,
        project: &ProjectRow,
        query: &str,
        now: i64,
        cx: &mut Cx<'_>,
    ) -> Div {
        let found: Vec<&SessionSummary> = project
            .sessions
            .iter()
            .filter(|session| query.is_empty() || session_matches(session, query))
            .collect();
        let all = self.more_sessions.contains(&project.name);
        let shown = if all { found.len() } else { FEW_SESSIONS };
        let mut list = div().pl(px(33.)).pb(px(8.)).flex().flex_col();
        for (index, session) in found.iter().take(shown).enumerate() {
            let key = format!("{}/{}", session.provider, session.session_id);
            let open = self.open_session.as_ref() == Some(&key);
            let model = if session.primary_model.is_empty() {
                super::theme::provider_display(&session.provider)
            } else {
                model_name(&session.primary_model).to_owned()
            };
            let total = session_amount(session).get(self.metric);
            let priced =
                session.estimated_cost_usd.is_some() || self.metric == super::model::Metric::Tokens;
            let line = div()
                .id(gpui::SharedString::from(format!("session-{row}-{index}")))
                .px(px(5.))
                .py(px(5.))
                .rounded(px(7.))
                .hover(|style| style.bg(rgba(HOVER)))
                .flex()
                .items_center()
                .gap(px(12.))
                .text_size(px(BODY))
                .line_height(px(20.))
                .child(logo(&self.assets, &session.provider, 20.))
                .child(div().flex_1().min_w_0().one_line().child(model))
                .child(
                    div()
                        .flex_none()
                        .text_size(px(13.))
                        .text_color(rgb(INK3))
                        .child(format_relative_time(session.last_seen_ms, now)),
                )
                .child(
                    div()
                        .w(px(66.))
                        .flex_none()
                        .flex()
                        .justify_end()
                        .child(if priced {
                            amount(self.metric, total, 2)
                        } else {
                            "No price".into()
                        }),
                );
            list = list
                .child(press(line, cx, move |this, _| {
                    this.open_session = (!open).then(|| key.clone());
                }))
                .when(open, |list| {
                    list.child(session_facts(session).pl(px(38.)).pt(px(4.)).pb(px(12.)))
                });
        }
        let name = project.name.clone();
        list.when(found.len() > FEW_SESSIONS, |list| {
            let label = if all {
                "Show fewer".to_owned()
            } else {
                format!("Show all {}", found.len())
            };
            list.child(div().pl(px(33.)).flex().child(text_button(
                ("more-sessions", row),
                label,
                cx,
                move |this, _| {
                    if !this.more_sessions.remove(&name) {
                        this.more_sessions.insert(name.clone());
                    }
                },
            )))
        })
    }
}
