//! Live: an office where every running agent has its own desk.
use chrono::{Local, TimeZone, Timelike};
use gpui::{
    AnyElement, BoxShadow, Div, FontWeight, IntoElement, Window, div, linear_color_stop,
    linear_gradient, point, prelude::*, px, rgb, rgba,
};

use super::{
    Dashboard,
    format::{count_of, dollars, format_relative_time, half_hours, model_name, work_time},
    model::{History, clock_hour},
    pixels::{Sheet, skyline},
    theme::{provider_display, with_alpha},
    ui::{
        BG, BODY, Cx, HOVER, INK, INK2, INK3, LINE, NEED, NEED_STRONG, ON_NEED, OneLine, RUN,
        SMALL, figure, go_button, icon, logo, note, press, section, text_button,
    },
};
use crate::{
    events::{StepItem, StepStatus},
    hud_pet::{Animation, PETS, Pet},
    live_agents::LiveAgentSnapshot,
    usage::HALF_HOURS,
};

const PANE_HEIGHT: f32 = 112.;
const DESK_WIDTH: f32 = 152.;
const SEAT_HEIGHT: f32 = 128.;
/// How long an agent stays at its desk after finishing.
const LINGER_MS: i64 = 3 * 60_000;
const MAX_STEPS: usize = 9;
const FEW_FINISHED: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Needs,
    Running,
    Thinking,
    Waiting,
    Finished,
}

impl State {
    fn from_phase(phase: &str) -> Self {
        match phase {
            "Needs input" => Self::Needs,
            "Running tools" => Self::Running,
            "Thinking" => Self::Thinking,
            _ => Self::Waiting,
        }
    }

    fn pose(self) -> Animation {
        match self {
            Self::Needs => Animation::Input,
            Self::Running => Animation::Running,
            Self::Thinking => Animation::Thinking,
            Self::Waiting => Animation::Waiting,
            Self::Finished => Animation::Done,
        }
    }
}

#[derive(Clone)]
struct Desk {
    id: String,
    provider: String,
    project: String,
    agent: Option<String>,
    state: State,
    started_at_ms: i64,
    elapsed_ms: u64,
    steps: Vec<StepItem>,
    activity: String,
    file: Option<String>,
    pet: &'static Pet,
}

/// The step being worked on, counted from zero.
fn current_step(steps: &[StepItem]) -> usize {
    steps
        .iter()
        .position(|step| step.status == StepStatus::InProgress)
        .unwrap_or_else(|| {
            steps
                .iter()
                .filter(|step| step.status != StepStatus::Pending)
                .count()
        })
        .min(steps.len().saturating_sub(1))
}

/// Running agents plus the ones that just finished. Desks keep their place and their
/// pet while agents come and go; only an agent that needs the user moves to the front.
fn desks(live: &LiveAgentSnapshot, companion: Option<&Pet>, now_ms: i64) -> Vec<Desk> {
    let elapsed = |since: i64| now_ms.saturating_sub(since).max(0) as u64;
    let active = live.active.iter().map(|agent| Desk {
        id: agent.id.clone(),
        provider: agent.provider_slug.clone(),
        project: agent.project.clone(),
        agent: agent.agent.clone(),
        state: State::from_phase(&agent.phase),
        started_at_ms: agent.started_at_ms,
        elapsed_ms: elapsed(agent.started_at_ms),
        steps: agent.steps.clone(),
        activity: agent.activity.clone(),
        file: agent.current_file.clone(),
        pet: &PETS[0],
    });
    let mut finished: Vec<Desk> = Vec::new();
    for run in &live.recent_completed {
        let running = live.active.iter().any(|agent| agent.id == run.id);
        let seen = finished.iter().any(|desk| desk.id == run.id);
        if !running && !seen && (0..LINGER_MS).contains(&(now_ms - run.completed_at_ms)) {
            finished.push(Desk {
                id: run.id.clone(),
                provider: run.provider_slug.clone(),
                project: run.project.clone(),
                agent: run.agent.clone(),
                state: State::Finished,
                started_at_ms: run.started_at_ms,
                elapsed_ms: run.duration_ms,
                steps: Vec::new(),
                activity: "Finished".into(),
                file: None,
                pet: &PETS[0],
            });
        }
    }
    let mut desks: Vec<Desk> = active.chain(finished).collect();
    desks.sort_by(|a, b| (a.started_at_ms, &a.id).cmp(&(b.started_at_ms, &b.id)));

    let crew: Vec<&'static Pet> = PETS
        .iter()
        .filter(|pet| pet.id != "off" && companion.is_none_or(|own| own.id != pet.id))
        .collect();
    let mut taken = vec![false; crew.len()];
    for desk in &mut desks {
        let hash = desk
            .id
            .bytes()
            .fold(0xCBF2_9CE4_8422_2325_u64, |hash, byte| {
                (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01B3)
            });
        let first = (hash % crew.len() as u64) as usize;
        let pick = (0..crew.len())
            .map(|step| (first + step) % crew.len())
            .find(|&index| !taken[index])
            .unwrap_or(first);
        taken[pick] = true;
        desk.pet = crew[pick];
    }
    desks.sort_by_key(|desk| desk.state != State::Needs);
    desks
}

fn headline(desks: &[Desk], spent_today: Option<f64>) -> (String, String) {
    let count = |wanted: &[State]| {
        desks
            .iter()
            .filter(|desk| wanted.contains(&desk.state))
            .count()
    };
    let needs = count(&[State::Needs]);
    let working = count(&[State::Running, State::Thinking]);
    let waiting = count(&[State::Waiting]);
    let finished = count(&[State::Finished]);
    let mut rest = Vec::new();
    let title = if needs > 0 {
        if working > 0 {
            rest.push(format!("{working} working"));
        }
        count_of(needs, "agent needs you", "agents need you")
    } else if working > 0 {
        count_of(working, "agent working", "agents working")
    } else if waiting > 0 {
        count_of(waiting, "agent waiting", "agents waiting")
    } else {
        "Nothing running".to_owned()
    };
    if waiting > 0 && (needs > 0 || working > 0) {
        rest.push(format!("{waiting} waiting"));
    }
    if finished > 0 {
        rest.push(format!("{finished} just finished"));
    }
    if rest.is_empty() {
        rest.push(match spent_today {
            Some(spent) => format!("{} today", dollars(spent, 2)),
            None => "Adding up today…".to_owned(),
        });
    }
    (title, rest.join(" · "))
}

fn glow(color: u32, alpha: u8, blur: f32) -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: rgba(with_alpha(color, alpha)).into(),
        offset: point(px(0.), px(0.)),
        blur_radius: px(blur),
        spread_radius: px(0.),
    }]
}

fn fade(top: f32, height: f32, left: f32, width: f32, from: u32, to: u32) -> Div {
    div()
        .absolute()
        .top(px(top))
        .left(px(left))
        .w(px(width))
        .h(px(height))
        .bg(linear_gradient(
            180.,
            linear_color_stop(rgb(from), 0.),
            linear_color_stop(rgb(to), 1.),
        ))
}

fn step_mark(status: StepStatus, accent: u32) -> Div {
    let mark = div()
        .size(px(14.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center();
    match status {
        StepStatus::Done => mark.child(icon("\u{E73E}", 11., RUN)),
        StepStatus::Failed => mark.child(icon("\u{E711}", 10., super::ui::BLOCKED)),
        StepStatus::InProgress => mark.child(
            div()
                .size(px(12.))
                .rounded_full()
                .border_4()
                .border_color(rgb(accent)),
        ),
        StepStatus::Pending | StepStatus::Skipped => mark.child(
            div()
                .size(px(12.))
                .rounded_full()
                .border_1()
                .border_color(rgb(0x55555E)),
        ),
    }
}

impl Dashboard {
    pub(super) fn live_page(
        &mut self,
        room: f32,
        window: &mut Window,
        cx: &mut Cx<'_>,
    ) -> AnyElement {
        let history = self.history();
        let spent_today = history.as_ref().map(|history| history.today.cost);
        let history = history.unwrap_or_default();
        let desks = desks(&self.live, self.companion(), crate::now_ms());
        let (title, detail) = headline(&desks, spent_today);
        let chosen = desks
            .iter()
            .find(|desk| self.desk.as_ref() == Some(&desk.id))
            .or(desks.first())
            .cloned();
        let chosen_id = chosen.as_ref().map(|desk| desk.id.clone());
        div()
            .child(figure(title))
            .child(note(detail))
            .child(self.office(&desks, chosen_id.as_deref(), &history, room, window, cx))
            .children(chosen.map(|desk| self.desk_details(desk, cx)))
            .children(self.shift_section(&history, room, cx))
            .children(self.finished_section(cx))
            .into_any_element()
    }

    fn office(
        &self,
        desks: &[Desk],
        chosen: Option<&str>,
        history: &History,
        room: f32,
        window: &Window,
        cx: &mut Cx<'_>,
    ) -> impl IntoElement + use<> {
        let width = f32::from(window.viewport_size().width);
        let left = (room - width) / 2.;
        let days: Vec<f64> = history.days.iter().map(|day| day.amount.cost).collect();
        let floor_top = PANE_HEIGHT + 46.;
        let mut pane = div()
            .relative()
            .mx(px(-4.))
            .p(px(4.))
            .rounded(px(8.))
            .bg(rgb(0x26262D))
            .child(div().rounded(px(4.)).overflow_hidden().child(skyline(
                room,
                PANE_HEIGHT,
                &days,
                Some(Local::now().hour()),
            )));
        for bar in 1..4 {
            pane = pane.child(
                div()
                    .absolute()
                    .top_0()
                    .left(px((room * bar as f32 / 4.).round() + 2.))
                    .w(px(4.))
                    .h_full()
                    .bg(rgb(0x26262D)),
            );
        }
        let mut floor = div()
            .relative()
            .flex()
            .flex_wrap()
            .justify_center()
            .gap(px(6.));
        for (index, desk) in desks.iter().enumerate() {
            let selected = chosen == Some(desk.id.as_str());
            floor = floor.child(self.desk(index, desk, selected, history, window, cx));
        }
        div()
            .relative()
            .mt(px(14.))
            .child(fade(0., 46., left, width, BG, 0x1B1B21))
            .child(fade(46., floor_top - 46., left, width, 0x1B1B21, 0x17171B))
            .child(
                fade(0., 0., left, width, 0x141417, BG)
                    .top(px(floor_top))
                    .h_auto()
                    .bottom_0(),
            )
            .child(pane)
            .child(if desks.is_empty() {
                self.empty_office(window).into_any_element()
            } else {
                floor.pt(px(14.)).pb(px(16.)).into_any_element()
            })
    }

    fn empty_office(&self, window: &Window) -> impl IntoElement + use<> {
        let pet = self.companion();
        let text = match (self.tray_running, pet) {
            (false, _) => "Discodex isn't running in the tray, so agents can't show up here. \
                Start it and come back."
                .to_owned(),
            (true, Some(pet)) => format!(
                "{} is minding the office. Start an agent and it gets its own desk.",
                pet.name()
            ),
            (true, None) => "Start an agent and it gets its own desk.".to_owned(),
        };
        div()
            .relative()
            .pt(px(18.))
            .pb(px(22.))
            .flex()
            .items_end()
            .justify_center()
            .gap(px(20.))
            .children(pet.map(|pet| {
                let size = self.sprite_size(2., window);
                let below = size.height - size.standing(Animation::Idle);
                div()
                    .mb(px(-below))
                    .child(self.sprite(pet, Animation::Idle, 2., true, window))
            }))
            .child(note(text).max_w(px(260.)).mb(px(16.)))
    }

    fn desk(
        &self,
        index: usize,
        desk: &Desk,
        selected: bool,
        history: &History,
        window: &Window,
        cx: &mut Cx<'_>,
    ) -> impl IntoElement + use<> {
        let needs = desk.state == State::Needs;
        let waiting = desk.state == State::Waiting;
        let color = if needs {
            NEED_STRONG
        } else {
            history.agents.color(&desk.provider)
        };
        let pose = desk.state.pose();
        let size = self.sprite_size(1.5, window);
        let shine = match desk.state {
            State::Needs => 0x55,
            State::Waiting => 0x14,
            _ => 0x38,
        };
        let seat = div()
            .relative()
            .h(px(SEAT_HEIGHT))
            .child(
                div()
                    .absolute()
                    .left(px(30.))
                    .right(px(30.))
                    .bottom(px(26.))
                    .h(px(26.))
                    .rounded_full()
                    .shadow(glow(color, shine, 34.)),
            )
            .child(
                div()
                    .absolute()
                    .left(px(-2.))
                    .top(px(SEAT_HEIGHT - size.standing(pose)))
                    .child(self.sprite(desk.pet, pose, 1.5, true, window)),
            )
            .child(
                div()
                    .absolute()
                    .right(px(22.))
                    .bottom_0()
                    .w(px(10.))
                    .h(px(11.))
                    .bg(rgb(0x34343D)),
            )
            .child(
                div()
                    .absolute()
                    .right(px(4.))
                    .bottom(px(10.))
                    .w(px(46.))
                    .h(px(38.))
                    .rounded(px(4.))
                    .bg(rgb(0x0D0D10))
                    .border_2()
                    .border_color(rgb(0x34343D))
                    .shadow(glow(color, if waiting { 0 } else { 0x60 }, 16.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(div().when(waiting, |logo| logo.opacity(0.55)).child(logo(
                        &self.assets,
                        &desk.provider,
                        24.,
                    ))),
            );
        let leg = || div().w(px(6.)).h(px(13.)).bg(rgb(0x2C2C34));
        let table = div()
            .child(div().h(px(6.)).rounded_t(px(2.)).bg(rgb(0x43434E)))
            .child(div().h(px(3.)).bg(rgb(0x2C2C34)))
            .child(
                div()
                    .px(px(10.))
                    .flex()
                    .justify_between()
                    .child(leg())
                    .child(leg()),
            );

        let at = current_step(&desk.steps);
        let time = work_time(desk.elapsed_ms);
        let line = match desk.state {
            State::Waiting => format!("Waiting, {time}"),
            State::Finished => format!("Finished, {time}"),
            _ if !desk.steps.is_empty() => {
                format!("{time}, step {} of {}", at + 1, desk.steps.len())
            }
            _ => time,
        };
        let progress = (2..=12).contains(&desk.steps.len()).then(|| {
            let count = desk.steps.len();
            let width = ((120. - 2. * count as f32) / count as f32).min(16.);
            div()
                .mt(px(4.))
                .flex()
                .justify_center()
                .gap(px(2.))
                .children(desk.steps.iter().enumerate().map(|(index, step)| {
                    let color = match step.status {
                        StepStatus::Pending => 0xFFFFFF24,
                        StepStatus::InProgress => with_alpha(color, 0x8C),
                        _ if index < at || desk.state == State::Finished => with_alpha(color, 255),
                        _ => with_alpha(color, 0xC0),
                    };
                    div()
                        .w(px(width))
                        .h(px(6.))
                        .rounded(px(1.5))
                        .bg(rgba(color))
                }))
        });
        let id = desk.id.clone();
        press(
            div()
                .id(("desk", index))
                .relative()
                .w(px(DESK_WIDTH))
                .px(px(5.))
                .pb(px(9.))
                .rounded(px(12.))
                .when(selected, |desk| desk.bg(rgba(0xFFFFFF0E)))
                .hover(|style| style.bg(rgba(if selected { 0xFFFFFF12 } else { HOVER })))
                .child(seat)
                .child(table)
                .child(
                    div()
                        .mt(px(5.))
                        .flex()
                        .flex_col()
                        .items_center()
                        .text_size(px(BODY))
                        .line_height(px(19.))
                        .child(
                            div()
                                .max_w_full()
                                .one_line()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(desk.project.clone()),
                        )
                        .children(progress)
                        .child(
                            div()
                                .text_size(px(SMALL))
                                .text_color(rgb(if needs { NEED } else { INK2 }))
                                .child(line),
                        ),
                )
                .when(needs, |desk| {
                    desk.child(
                        div()
                            .absolute()
                            .right_0()
                            .top(px(10.))
                            .px(px(9.))
                            .py(px(3.))
                            .rounded(px(9.))
                            .rounded_br(px(2.))
                            .bg(rgb(NEED))
                            .text_size(px(SMALL))
                            .line_height(px(18.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(ON_NEED))
                            .child("Needs you"),
                    )
                }),
            cx,
            move |this, _| this.desk = Some(id.clone()),
        )
        .when(selected, |desk| desk.border_color(rgba(0xFFFFFF1E)))
    }

    fn desk_details(&self, desk: Desk, cx: &mut Cx<'_>) -> impl IntoElement + use<> {
        let accent = self.theme().accent;
        let agent = match &desk.agent {
            Some(model) => format!(
                "{} with {}",
                provider_display(&desk.provider),
                model_name(model)
            ),
            None => provider_display(&desk.provider),
        };
        let doing = match &desk.file {
            Some(file) => format!("{}: {file}", desk.activity),
            None => desk.activity.clone(),
        };
        let at = current_step(&desk.steps);
        let first = at
            .saturating_sub(MAX_STEPS / 3)
            .min(desk.steps.len().saturating_sub(MAX_STEPS));
        let after = desk.steps.len().saturating_sub(first + MAX_STEPS);
        let more = |text: String| div().pl(px(24.)).text_color(rgb(INK3)).child(text);
        let steps = desk.steps.iter().skip(first).take(MAX_STEPS).map(|step| {
            let (color, weight) = match step.status {
                StepStatus::InProgress => (INK, FontWeight::SEMIBOLD),
                StepStatus::Pending | StepStatus::Skipped => (INK3, FontWeight::NORMAL),
                StepStatus::Done | StepStatus::Failed => (INK2, FontWeight::NORMAL),
            };
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .text_color(rgb(color))
                .font_weight(weight)
                .child(step_mark(step.status, accent))
                .child(div().min_w_0().one_line().child(step.title.clone()))
        });
        let list = (!desk.steps.is_empty()).then(|| {
            div()
                .mt(px(12.))
                .flex()
                .flex_col()
                .gap(px(6.))
                .text_size(px(13.))
                .line_height(px(18.))
                .when(first > 0, |list| {
                    list.child(more(format!("{first} earlier")))
                })
                .children(steps)
                .when(after > 0, |list| list.child(more(format!("{after} more"))))
        });
        let (provider, project) = (desk.provider.clone(), desk.project.clone());
        div()
            .pt(px(14.))
            .flex()
            .items_start()
            .gap(px(16.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_size(px(17.))
                            .line_height(px(24.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .one_line()
                            .child(desk.project),
                    )
                    .child(note(agent))
                    .when(desk.state != State::Finished, |details| {
                        details.child(
                            div()
                                .mt(px(8.))
                                .text_size(px(BODY))
                                .line_height(px(19.))
                                .child(doing),
                        )
                    })
                    .children(list),
            )
            .child(go_button("go", "Go to agent", cx, move |this, _| {
                if !crate::foreground::focus_provider_window(&provider, &project) {
                    let name = provider_display(&provider);
                    this.say(format!("Couldn't find an open window for {name}."));
                }
            }))
    }

    /// The last 24 hours as half-hour cells, one row per agent.
    fn shift_section(
        &self,
        history: &History,
        room: f32,
        cx: &mut Cx<'_>,
    ) -> Option<impl IntoElement + use<>> {
        const ROW: f32 = 22.;
        const TOTAL: f32 = 62.;
        if history.shifts.is_empty() {
            return None;
        }
        let name = if room >= 600. { 122. } else { 34. };
        let cell = (room - name - TOTAL) / HALF_HOURS as f32;
        let (work, any, most) = history.shift_totals();
        let rows = history.shifts.len();
        let mut sheet = Sheet::default();
        for (row, shift) in history.shifts.iter().enumerate() {
            let color = history.agents.list[shift.agent].color;
            for (slot, count) in shift.slots.iter().enumerate() {
                let color = if *count > 0 {
                    with_alpha(color, 255)
                } else {
                    0xFFFFFF0E
                };
                let (x, y) = (name + slot as f32 * cell, row as f32 * ROW + 2.);
                sheet.rounded(x, y, cell - 2., 16., color, 2.);
            }
        }
        let clock = |slot: usize| {
            let at = history.shift_start_ms + slot as i64 * crate::usage::HALF_HOUR_MS;
            Local.timestamp_millis_opt(at).single()
        };
        let text = self
            .hovered_shift
            .filter(|(row, _)| *row < rows)
            .and_then(|(row, slot)| {
                let shift = &history.shifts[row];
                let time = |slot| Some(clock(slot)?.format("%-I:%M %p").to_string());
                let busy = shift.slots.get(slot).is_some_and(|count| *count > 0);
                Some(format!(
                    "{} was {} from {} to {}",
                    history.agents.list[shift.agent].name,
                    if busy { "working" } else { "quiet" },
                    time(slot)?,
                    time(slot + 1)?
                ))
            })
            .unwrap_or_else(|| {
                let together = if most > 1 {
                    format!("Up to {most} agents at the same time. ")
                } else {
                    String::new()
                };
                format!("{together}Last 24 hours, in half-hour blocks.")
            });
        let names = history.shifts.iter().enumerate().map(|(row, shift)| {
            let agent = &history.agents.list[shift.agent];
            div()
                .absolute()
                .top(px(row as f32 * ROW))
                .left_0()
                .w(px(name - 8.))
                .h(px(20.))
                .flex()
                .items_center()
                .gap(px(8.))
                .text_size(px(13.))
                .child(logo(&self.assets, &agent.slug, 17.))
                .when(name > 40., |label| {
                    label.child(div().min_w_0().one_line().child(agent.name.clone()))
                })
        });
        let label = |right: bool| {
            div()
                .absolute()
                .when(right, |label| label.right_0())
                .whitespace_nowrap()
                .text_size(px(SMALL))
                .line_height(px(20.))
        };
        let totals = history.shifts.iter().enumerate().map(|(row, shift)| {
            label(true)
                .top(px(row as f32 * ROW))
                .text_color(rgb(INK2))
                .child(half_hours(shift.busy()))
        });
        let bottom = rows as f32 * ROW;
        let hours = (0..HALF_HOURS).step_by(12).filter_map(|slot| {
            Some(
                label(false)
                    .left(px(name + slot as f32 * cell))
                    .top(px(bottom))
                    .text_color(rgb(INK3))
                    .child(clock_hour(clock(slot)?.hour())),
            )
        });
        let title = if work == any {
            format!("{} of work", half_hours(work))
        } else {
            format!("{} of work in {}", half_hours(work), half_hours(any))
        };
        Some(
            section()
                .child(figure(title))
                .child(note(text).mb(px(12.)))
                .child(
                    self.pointer_area("shift", room, bottom + 20., cx, move |this, at| {
                        let next = at.and_then(|at| {
                            let (row, slot) = (at.y / ROW, (at.x - name) / cell);
                            ((0. ..rows as f32).contains(&row)
                                && (0. ..HALF_HOURS as f32).contains(&slot))
                            .then_some((row as usize, slot as usize))
                        });
                        std::mem::replace(&mut this.hovered_shift, next) != next
                    })
                    .child(sheet.element(room, bottom).absolute())
                    .children(names)
                    .children(totals)
                    .children(hours)
                    .child(
                        label(true)
                            .top(px(bottom))
                            .text_color(rgb(INK3))
                            .child("Now"),
                    ),
                ),
        )
    }

    fn finished_section(&self, cx: &mut Cx<'_>) -> Option<impl IntoElement + use<>> {
        let runs = &self.live.recent_completed;
        if runs.is_empty() {
            return None;
        }
        let shown = if self.all_finished {
            runs.len()
        } else {
            FEW_FINISHED
        };
        let now = crate::now_ms();
        let rows = runs.iter().take(shown).enumerate().map(|(index, run)| {
            div()
                .flex()
                .items_center()
                .gap(px(12.))
                .py(px(8.))
                .when(index > 0, |row| row.border_t_1().border_color(rgba(LINE)))
                .text_size(px(BODY))
                .line_height(px(20.))
                .child(logo(&self.assets, &run.provider_slug, 20.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .one_line()
                        .child(run.project.clone()),
                )
                .child(
                    div()
                        .text_color(rgb(INK2))
                        .child(work_time(run.duration_ms)),
                )
                .child(
                    div()
                        .w(px(74.))
                        .flex()
                        .justify_end()
                        .text_color(rgb(INK3))
                        .child(format_relative_time(run.completed_at_ms, now)),
                )
        });
        Some(
            section()
                .child(figure("Finished runs").mb(px(6.)))
                .children(rows)
                .when(runs.len() > FEW_FINISHED, |list| {
                    let label = if self.all_finished {
                        "Show fewer".to_owned()
                    } else {
                        format!("Show all {}", runs.len())
                    };
                    list.child(
                        div().mt(px(6.)).flex().child(
                            text_button("finished", label, cx, |this, _| {
                                this.all_finished = !this.all_finished;
                            })
                            .ml(px(-6.)),
                        ),
                    )
                }),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live_agents::{CompletedAgentEntry, LiveAgentEntry};

    fn agent(id: &str, phase: &str, started_at_ms: i64) -> LiveAgentEntry {
        LiveAgentEntry {
            id: id.into(),
            provider_slug: "codex".into(),
            provider_name: "OpenAI Codex".into(),
            project: id.into(),
            project_stack: None,
            current_file: None,
            current_language: None,
            activity: "Working".into(),
            phase: phase.into(),
            agent: None,
            started_at_ms,
            last_activity_ms: started_at_ms,
            active_tools_count: 0,
            steps: Vec::new(),
        }
    }

    #[test]
    fn desks_keep_their_order_and_pets_while_agents_change_phase() {
        let mut live = LiveAgentSnapshot {
            active: vec![
                agent("b", "Thinking", 20),
                agent("a", "Running tools", 10),
                agent("c", "Waiting", 30),
            ],
            ..Default::default()
        };
        let own = crate::hud_pet::find("bandit");
        let before = desks(&live, Some(own), 1_000);
        let names = |desks: &[Desk]| desks.iter().map(|d| d.id.clone()).collect::<Vec<_>>();
        assert_eq!(names(&before), ["a", "b", "c"]);
        assert!(before.iter().all(|desk| desk.pet.id != "bandit"));

        live.active[2].phase = "Needs input".into();
        let after = desks(&live, Some(own), 2_000);
        assert_eq!(names(&after), ["c", "a", "b"]);
        for desk in &after {
            let same = before.iter().find(|other| other.id == desk.id).unwrap();
            assert_eq!(same.pet.id, desk.pet.id);
        }
    }

    #[test]
    fn finished_agents_linger_briefly_and_headlines_stay_short() {
        let done = |id: &str, completed_at_ms| CompletedAgentEntry {
            id: id.into(),
            provider_slug: "codex".into(),
            provider_name: "OpenAI Codex".into(),
            project: id.into(),
            agent: None,
            started_at_ms: 0,
            completed_at_ms,
            duration_ms: 60_000,
            steps: Vec::new(),
        };
        let now = LINGER_MS * 2;
        let live = LiveAgentSnapshot {
            active: vec![
                agent("a", "Needs input", 10),
                agent("b", "Running tools", 20),
            ],
            recent_completed: vec![done("a", now - 5), done("new", now - 10), done("old", 1)],
            ..Default::default()
        };
        let desks = desks(&live, None, now);
        assert_eq!(
            desks.len(),
            3,
            "a running agent has one desk and old runs have none"
        );
        assert_eq!(
            headline(&desks, Some(5.0)),
            (
                "1 agent needs you".to_owned(),
                "1 working · 1 just finished".to_owned()
            )
        );
        assert_eq!(
            headline(&[], Some(80.4)),
            ("Nothing running".to_owned(), "$80.40 today".to_owned())
        );
    }

    #[test]
    fn the_current_step_is_the_running_one_or_the_next_one() {
        let step = |status| StepItem {
            title: String::new(),
            status,
        };
        use StepStatus::{Done, InProgress, Pending};
        assert_eq!(
            current_step(&[step(Done), step(InProgress), step(Pending)]),
            1
        );
        assert_eq!(current_step(&[step(Done), step(Pending), step(Pending)]), 1);
        assert_eq!(current_step(&[step(Done), step(Done)]), 1);
        assert_eq!(current_step(&[]), 0);
    }
}
