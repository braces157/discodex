//! Discord: what the app knows on the left, what your profile shows on the right.
use gpui::{
    AnyElement, Bounds, Div, FontWeight, IntoElement, PathBuilder, Pixels, SharedString, Window,
    canvas, div, fill, img, linear_color_stop, linear_gradient, point, prelude::*, px, rgb, rgba,
    size,
};

use super::{
    Dashboard,
    model::History,
    pixels::skyline,
    theme::{provider_display, with_alpha},
    ui::{
        BLOCKED, BODY, Cx, INK, INK2, INK3, LINE, OneLine, RAISED, RAISED_HOVER, SMALL, WARN,
        banner, blend, chevron, figure, icon, logo, note, press, section, switch, text_button,
    },
};
use crate::{
    config::PrivacySettings,
    events::StepSummary,
    hud_pet::Animation,
    live_agents::{LiveAgentEntry, phase_priority, redact_activity_for_privacy},
    provider::Provider,
};

const ROW: f32 = 52.;
const WIRES: f32 = 58.;
const PROFILE: f32 = 334.;
/// Height where every wire reaches the profile card.
const SOCKET: f32 = 200.;
const CARD: u32 = 0x232428;
const CARD_DARK: u32 = 0x1A1B1E;
const CARD_INK: u32 = 0xDBDEE1;
const CARD_INK2: u32 = 0xB5BAC1;
const HIDDEN_PROJECT: &str = "Private workspace";

#[derive(Clone, Debug, PartialEq)]
enum Part {
    Text(String),
    /// Something the user keeps private, drawn as this many pixel blocks.
    Hidden(usize),
}

/// What one agent would put on the profile, following the same rules as the sender.
#[derive(Clone, Debug, PartialEq)]
struct Card {
    provider: Provider,
    details: Vec<Part>,
    state: Vec<Part>,
    started_at_ms: Option<i64>,
}

fn text(value: impl Into<String>) -> Option<Part> {
    Some(Part::Text(value.into()))
}

fn visible(value: Option<&str>) -> Option<&str> {
    value.filter(|value| !value.trim().is_empty())
}

impl Card {
    fn from_agent(agent: &LiveAgentEntry, privacy: &PrivacySettings) -> Option<Self> {
        let provider = Provider::from_config_key(&agent.provider_slug)?;
        let project = if !privacy.show_project_names || agent.project == HIDDEN_PROJECT {
            Some(Part::Hidden(9))
        } else if agent.project == provider.display_name() {
            None
        } else {
            text(&agent.project)
        };
        let file = visible(agent.current_file.as_deref()).map(|file| {
            if privacy.show_file_names {
                Part::Text(file.to_owned())
            } else {
                Part::Hidden(7)
            }
        });
        let reasoning = shares_reasoning(privacy);
        let mut activity = redact_activity_for_privacy(&agent.activity, privacy.show_project_names);
        if !reasoning && activity.starts_with("Reasoning:") {
            activity = "Thinking through changes".into();
        }
        let steps = StepSummary::from_steps(&agent.steps);
        let badge = steps.as_ref().map(StepSummary::count_label);
        let step = steps
            .and_then(|steps| steps.current)
            .filter(|step| reasoning && !step.trim().is_empty());
        // A thinking agent shows its step instead of the generic activity.
        let (activity, step) = if agent.phase == "Thinking" {
            (step.unwrap_or(activity), None)
        } else {
            (activity, step)
        };
        let context = agent
            .current_language
            .as_deref()
            .or(agent.project_stack.as_deref());
        let mut card = Self {
            provider,
            details: [
                agent.agent.as_deref().and_then(text),
                project,
                context.and_then(text),
            ]
            .into_iter()
            .flatten()
            .collect(),
            state: [
                badge.and_then(text),
                file,
                text(activity),
                step.and_then(text),
            ]
            .into_iter()
            .flatten()
            .collect(),
            started_at_ms: Some(agent.started_at_ms),
        };
        if card.details.is_empty() {
            card.details.extend(text(provider.display_name()));
        }
        Some(card)
    }
}

fn shares_reasoning(privacy: &PrivacySettings) -> bool {
    privacy.share_reasoning && privacy.show_project_names && privacy.show_file_names
}

/// The agents Discord would show, best first, one per app.
fn on_stage<'a>(active: &'a [LiveAgentEntry], order: &[Provider]) -> Vec<&'a LiveAgentEntry> {
    let mut agents: Vec<(Option<usize>, bool, &LiveAgentEntry)> = active
        .iter()
        .filter_map(|agent| {
            let provider = Provider::from_config_key(&agent.provider_slug)?;
            let rank = order.iter().position(|other| *other == provider);
            Some((rank, provider != Provider::T3Code, agent))
        })
        .collect();
    agents.sort_by(|a, b| {
        let key = |item: &(Option<usize>, bool, &LiveAgentEntry)| {
            (
                item.0.unwrap_or(usize::MAX),
                item.0.is_none() && item.1,
                std::cmp::Reverse(phase_priority(&item.2.phase)),
                std::cmp::Reverse(item.2.last_activity_ms),
            )
        };
        key(a).cmp(&key(b))
    });
    let mut chosen: Vec<&LiveAgentEntry> = Vec::new();
    for (_, _, agent) in agents {
        if !chosen
            .iter()
            .any(|other| other.provider_slug == agent.provider_slug)
        {
            chosen.push(agent);
        }
    }
    chosen
}

#[derive(Clone, Copy, PartialEq)]
enum Gate {
    Open,
    /// Closed by the user's choice.
    Closed,
    /// Never sent, whatever the settings say.
    Never,
}

fn wire(y: f32, along: f32) -> (f32, f32) {
    const STRAIGHT: f32 = 20.;
    let curve = (SOCKET - y).abs() * 0.92 + 34.;
    let distance = along * (STRAIGHT + curve);
    if distance <= STRAIGHT {
        return (4. + distance, y);
    }
    let t = ((distance - STRAIGHT) / curve).min(1.);
    let mix = |a: f32, b: f32, c: f32, d: f32| {
        let u = 1. - t;
        u * u * u * a + 3. * u * u * t * b + 3. * u * t * t * c + t * t * t * d
    };
    (mix(24., 50., 32., 58.), mix(y, y, SOCKET, SOCKET))
}

fn paint_wires(
    bounds: Bounds<Pixels>,
    gates: &[Gate],
    accent: u32,
    seconds: Option<f32>,
    window: &mut Window,
) {
    let at = |x: f32, y: f32| bounds.origin + point(px(x), px(y));
    let block = |x: f32, y: f32, w: f32, h: f32| Bounds::new(at(x, y), size(px(w), px(h)));
    for (index, gate) in gates.iter().enumerate() {
        let y = index as f32 * ROW + ROW / 2.;
        if *gate == Gate::Open {
            let mut line = PathBuilder::stroke(px(2.5));
            line.move_to(at(4., y));
            line.line_to(at(24., y));
            line.cubic_bezier_to(at(58., SOCKET), at(50., y), at(32., SOCKET));
            if let Ok(path) = line.build() {
                window.paint_path(path, rgba(with_alpha(accent, 0xB0)));
            }
        } else {
            window.paint_quad(fill(block(4., y - 1.25, 9., 2.5), rgb(0x4A4A55)));
            let color = if *gate == Gate::Never {
                BLOCKED
            } else {
                0x6B6B77
            };
            window.paint_quad(fill(block(13., y - 9., 6., 18.), rgb(color)).corner_radii(px(2.)));
        }
    }
    let Some(seconds) = seconds else { return };
    for (index, _) in gates
        .iter()
        .enumerate()
        .filter(|(_, gate)| **gate == Gate::Open)
    {
        let y = index as f32 * ROW + ROW / 2.;
        for packet in 0..2 {
            let start = index as f32 * 0.21 + packet as f32 * 0.5;
            let (x, y) = wire(y, (seconds / 2.6 + start).fract());
            window
                .paint_quad(fill(block(x - 3.5, y - 3.5, 7., 7.), rgb(INK)).corner_radii(px(1.5)));
        }
    }
}

fn clock(ms: i64) -> String {
    let seconds = ms.max(0) / 1_000;
    let (hours, minutes, seconds) = (seconds / 3_600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes:02}:{seconds:02}")
    }
}

/// Text pieces joined with dots. Hidden ones become blocks.
fn parts_line(parts: &[Part]) -> Div {
    let mut line = div().flex().items_center().overflow_hidden();
    let mut text = String::new();
    for (index, part) in parts.iter().enumerate() {
        if index > 0 {
            text.push_str(" • ");
        }
        match part {
            Part::Text(part) => text.push_str(part),
            Part::Hidden(blocks) => {
                let before = std::mem::take(&mut text);
                line = line
                    .child(div().flex_none().whitespace_nowrap().child(before))
                    .child(
                        div().flex_none().flex().gap(px(1.5)).children(
                            (0..*blocks).map(|_| {
                                div().w(px(5.)).h(px(10.)).rounded(px(1.)).bg(rgb(0x4A4C55))
                            }),
                        ),
                    );
            }
        }
    }
    // Only the end of the line may be cut off.
    line.child(div().min_w_0().one_line().child(text))
}

impl Dashboard {
    pub(super) fn discord_page(
        &mut self,
        room: f32,
        window: &mut Window,
        cx: &mut Cx<'_>,
    ) -> AnyElement {
        let history = self.history().unwrap_or_default();
        let config = &self.presence.config;
        let on = config.enabled;
        let accent = self.theme().accent;
        let ids = config.effective_discord_application_ids().len();
        let needs_id = ids == 0;
        let wide = room >= 600.;
        let (gates, rows) = self.gates(cx);
        let mut stage = div()
            .mt(px(14.))
            .flex()
            .items_start()
            .when(!wide, |stage| stage.flex_col().gap(px(18.)));
        stage = stage.child(rows.map(|rows| {
            if wide {
                rows.w(px(room - WIRES - PROFILE))
            } else {
                rows.w_full()
            }
        }));
        if wide {
            let seconds = self.motion().then(|| self.started.elapsed().as_secs_f32());
            self.moving.set(true);
            let height = gates.len() as f32 * ROW;
            stage = stage.child(
                canvas(
                    |_, _, _| {},
                    move |bounds, (), window, _| {
                        paint_wires(bounds, &gates, accent, seconds, window);
                    },
                )
                .w(px(WIRES))
                .h(px(height))
                .flex_none(),
            );
        }
        let profile = self.profile(
            &history,
            ids.max(1),
            if wide { PROFILE } else { room },
            window,
        );
        div()
            .when(needs_id, |page| {
                page.child(
                    banner("Discord needs an app ID in the settings file first.", WARN).child(
                        text_button("add-id", "Open settings file", cx, |this, _| {
                            this.open_settings_file();
                        }),
                    ),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(16.))
                    .child(
                        div()
                            .child(figure(if on {
                                "What gets through"
                            } else {
                                "Nothing gets through"
                            }))
                            .child(note(if on {
                                "Flip a switch and watch your profile change."
                            } else {
                                "Your profile shows no activity."
                            })),
                    )
                    .child(switch("discord-on", on, accent, cx, move |this, _| {
                        this.presence.set("", "enabled", !on);
                    })),
            )
            .child(stage.child(profile))
            .when(on, |page| {
                page.child(self.priority_section(&history, ids, cx))
            })
            .into_any_element()
    }

    fn gates(&self, cx: &mut Cx<'_>) -> (Vec<Gate>, Div) {
        let config = &self.presence.config;
        let privacy = config.privacy.clone();
        let accent = self.theme().accent;
        let names = privacy.show_project_names && privacy.show_file_names;
        type Row = (
            &'static str,
            Option<&'static str>,
            bool,
            Option<(&'static str, bool)>,
        );
        let rows: [Row; 7] = [
            ("App, model and language", Some("Always shown"), true, None),
            (
                "Project name",
                None,
                privacy.show_project_names,
                Some(("show_project_names", privacy.show_project_names)),
            ),
            (
                "File name",
                None,
                privacy.show_file_names,
                Some(("show_file_names", privacy.show_file_names)),
            ),
            (
                "Reasoning and current step",
                Some(if names {
                    "Can reveal private text"
                } else {
                    "Needs project and file names"
                }),
                shares_reasoning(&privacy),
                Some(("share_reasoning", privacy.share_reasoning)),
            ),
            ("Prompts and replies", None, false, None),
            ("Code and commands", None, false, None),
            ("Costs and tokens", None, false, None),
        ];
        let mut gates = Vec::new();
        let mut list = div().flex_none().flex().flex_col();
        for (index, (label, detail, open, setting)) in rows.into_iter().enumerate() {
            let open = open && config.enabled;
            let never = setting.is_none() && index > 0;
            gates.push(if open {
                Gate::Open
            } else if never {
                Gate::Never
            } else {
                Gate::Closed
            });
            let row = div()
                .h(px(ROW))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(10.))
                .when(index > 0, |row| row.border_t_1().border_color(rgba(LINE)))
                .text_size(px(BODY))
                .line_height(px(19.))
                .text_color(rgb(if open { INK } else { INK2 }))
                .child(div().min_w_0().child(label).children(detail.map(|detail| {
                    div()
                        .text_size(px(SMALL))
                        .line_height(px(17.))
                        .text_color(rgb(INK2))
                        .child(SharedString::from(detail.to_owned()))
                })))
                .children(setting.map(|(key, on)| {
                    switch(key, on, accent, cx, move |this, _| {
                        this.presence.set("privacy", key, !on);
                    })
                }))
                .when(never, |row| {
                    row.child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .text_size(px(SMALL))
                            .text_color(rgb(INK3))
                            .child(icon("\u{E72E}", 12., INK3))
                            .child("Never sent"),
                    )
                });
            list = list.child(row);
        }
        (gates, list)
    }

    /// Cards for running agents, or an example made from the last session.
    fn cards(&self, slots: usize) -> (Vec<Card>, bool) {
        let config = &self.presence.config;
        let live: Vec<Card> = on_stage(&self.live.active, &config.priority_providers())
            .into_iter()
            .filter_map(|agent| Card::from_agent(agent, &config.privacy))
            .take(slots)
            .collect();
        if !live.is_empty() {
            return (live, false);
        }
        let last = self.bundle.as_ref().and_then(|bundle| {
            bundle
                .all
                .sessions
                .iter()
                .max_by_key(|session| session.last_seen_ms)
        });
        let example = last.and_then(|session| {
            let provider = Provider::from_config_key(&session.provider)?;
            let agent = LiveAgentEntry {
                id: String::new(),
                provider_slug: session.provider.clone(),
                provider_name: provider.display_name().into(),
                project: session.project.clone(),
                project_stack: None,
                current_file: None,
                current_language: None,
                activity: provider.default_activity().into(),
                phase: "Running tools".into(),
                agent: (!session.primary_model.is_empty()).then(|| session.primary_model.clone()),
                started_at_ms: 0,
                last_activity_ms: 0,
                active_tools_count: 0,
                steps: Vec::new(),
            };
            let mut card = Card::from_agent(&agent, &config.privacy)?;
            card.started_at_ms = None;
            Some(card)
        });
        (example.into_iter().collect(), true)
    }

    fn profile(
        &self,
        history: &History,
        slots: usize,
        width: f32,
        window: &Window,
    ) -> impl IntoElement + use<> {
        let on = self.presence.config.enabled;
        let accent = self.theme().accent;
        let days: Vec<f64> = history.days.iter().map(|day| day.amount.cost).collect();
        let (cards, example) = if on {
            self.cards(slots)
        } else {
            (Vec::new(), false)
        };
        let banner_art = div()
            .h(px(84.))
            .rounded_t(px(12.))
            .bg(linear_gradient(
                180.,
                linear_color_stop(rgb(blend(0x14151A, accent, 0.45)), 0.),
                linear_color_stop(rgb(blend(0x14151A, accent, 0.18)), 1.),
            ))
            .child(skyline(width, 84., &days, None));
        let working = on && !example && !cards.is_empty();
        let pose = if working {
            Animation::Running
        } else {
            Animation::Idle
        };
        // The ring is a circle behind the picture, because borders paint over children.
        let circle = |size: f32, color: u32| {
            div()
                .size(px(size))
                .rounded_full()
                .bg(rgb(color))
                .flex()
                .items_center()
                .justify_center()
        };
        let avatar = circle(88., CARD)
            .absolute()
            .left(px(14.))
            .top(px(44.))
            .child(
                circle(76., blend(0x17181C, accent, 0.3)).map(|face| match self.companion() {
                    Some(pet) => face.child(self.sprite(pet, pose, 0.9, true, window)),
                    None => face.child(img(self.assets.brand.clone()).size(px(44.))),
                }),
            )
            .child(
                circle(24., CARD)
                    .absolute()
                    .right(px(1.))
                    .bottom(px(1.))
                    .child(circle(15., 0x43B581)),
            );
        let status = match (on, cards.is_empty()) {
            (true, false) if example => "Example from your last session",
            (true, false) => "Online",
            _ => "Online, no activity",
        };
        let void = cards.is_empty().then(|| {
            div()
                .mx(px(12.))
                .mt(px(10.))
                .px(px(14.))
                .py(px(16.))
                .rounded(px(10.))
                .bg(rgb(CARD_DARK))
                .text_size(px(13.))
                .text_color(rgb(CARD_INK2))
                .child("No activity to show.")
        });
        let now = crate::now_ms();
        let cards: Vec<Div> = cards
            .iter()
            .enumerate()
            .map(|(index, card)| self.activity_card(card, index > 0, now))
            .collect();
        div()
            .relative()
            .w(px(width))
            .flex_none()
            .pb(px(12.))
            .rounded(px(12.))
            .overflow_hidden()
            .bg(rgb(CARD))
            .text_color(rgb(CARD_INK))
            .child(banner_art)
            .child(avatar)
            .child(
                div()
                    .mt(px(46.))
                    .px(px(16.))
                    .child(
                        div()
                            .text_size(px(18.))
                            .line_height(px(24.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(0xFFFFFF))
                            .child("You"),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .line_height(px(18.))
                            .text_color(rgb(CARD_INK2))
                            .child(status),
                    ),
            )
            .children(cards)
            .children(void)
    }

    fn activity_card(&self, card: &Card, watching: bool, now: i64) -> Div {
        let name = card.provider.display_name();
        let slug = card.provider.logo_slug();
        // Discord fits the second app into one line under its name.
        let lines = if watching {
            vec![card.details.iter().chain(&card.state).cloned().collect()]
        } else {
            vec![card.details.clone(), card.state.clone()]
        };
        let art = div()
            .relative()
            .flex_none()
            .size(px(56.))
            .child(logo(&self.assets, slug, 54.))
            .child(
                div()
                    .absolute()
                    .right(px(-4.))
                    .bottom(px(-4.))
                    .size(px(24.))
                    .rounded_full()
                    .border_2()
                    .border_color(rgb(CARD_DARK))
                    .bg(rgb(0x101114))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(img(self.assets.brand.clone()).size(px(15.))),
            );
        div()
            .mx(px(12.))
            .mt(px(10.))
            .px(px(12.))
            .py(px(11.))
            .rounded(px(10.))
            .bg(rgb(CARD_DARK))
            .child(
                div()
                    .mb(px(8.))
                    .text_size(px(SMALL))
                    .line_height(px(17.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(if watching { "Watching" } else { "Playing" }),
            )
            .child(
                div().flex().items_center().gap(px(12.)).child(art).child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(SMALL))
                        .line_height(px(18.))
                        .child(
                            div()
                                .text_size(px(14.))
                                .line_height(px(19.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(0xFFFFFF))
                                .one_line()
                                .child(name),
                        )
                        .children(lines.iter().map(|parts: &Vec<Part>| parts_line(parts)))
                        .children(card.started_at_ms.map(|started| {
                            div().text_color(rgb(0x57C78A)).child(clock(now - started))
                        })),
                ),
            )
    }

    fn priority_section(
        &self,
        history: &History,
        ids: usize,
        cx: &mut Cx<'_>,
    ) -> impl IntoElement + use<> {
        let config = &self.presence.config;
        let accent = self.theme().accent;
        let order = config.priority_providers();
        let two = config.dual_presence;
        let used = history
            .agents
            .list
            .iter()
            .map(|agent| agent.slug.as_str())
            .chain(self.live.active.iter().map(|a| a.provider_slug.as_str()))
            .filter_map(Provider::from_config_key);
        let mut shown = order.clone();
        for provider in used {
            if !shown.contains(&provider) {
                shown.push(provider);
            }
        }
        let rest: Vec<Provider> = Provider::ALL
            .into_iter()
            .filter(|provider| !shown.contains(provider))
            .collect();
        let live = self
            .live
            .active
            .iter()
            .filter_map(|agent| Provider::from_config_key(&agent.provider_slug))
            .collect::<Vec<_>>();
        let chips: Vec<Div> = shown
            .iter()
            .enumerate()
            .map(|(index, provider)| {
                let rank = (index < order.len()).then_some(index);
                self.priority_chip(*provider, rank, live.contains(provider), accent, cx)
            })
            .collect();
        let more = self.more_agents.then(|| {
            let chips: Vec<Div> = rest
                .iter()
                .map(|provider| self.priority_chip(*provider, None, false, accent, cx))
                .collect();
            div()
                .mt(px(8.))
                .flex()
                .flex_wrap()
                .gap(px(8.))
                .children(chips)
        });
        let two_note = (two && ids == 1).then(|| {
            note("Showing two needs a second Discord app ID in the settings file.").mt(px(6.))
        });
        section()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(16.))
                    .child(div().min_w_0().child(figure("Who goes first")).child(note(
                        if order.is_empty() {
                            "The busiest agent, for now. Click one to put it first."
                        } else {
                            "Click an agent to move it to the front."
                        },
                    )))
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .child("Show two")
                            .child(switch("show-two", two, accent, cx, move |this, _| {
                                this.presence.set("", "dual_presence", !two);
                            })),
                    ),
            )
            .children(two_note)
            .child(
                div()
                    .mt(px(12.))
                    .flex()
                    .flex_wrap()
                    .gap(px(8.))
                    .children(chips),
            )
            .child(
                div()
                    .mt(px(10.))
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(press(
                        div()
                            .id("more-agents")
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .py(px(2.))
                            .rounded(px(5.))
                            .text_size(px(13.))
                            .text_color(rgb(INK2))
                            .hover(|style| style.text_color(rgb(INK)))
                            .child(chevron(self.more_agents))
                            .child(format!("{} more agents", rest.len())),
                        cx,
                        |this, _| this.more_agents = !this.more_agents,
                    ))
                    .when(!order.is_empty(), |row| {
                        row.child(text_button(
                            "automatic",
                            "Let the app decide",
                            cx,
                            |this, _| {
                                this.presence.clear_priority();
                            },
                        ))
                    }),
            )
            .children(more)
    }

    fn priority_chip(
        &self,
        provider: Provider,
        rank: Option<usize>,
        live: bool,
        accent: u32,
        cx: &mut Cx<'_>,
    ) -> Div {
        let slug = provider.logo_slug();
        let id = |part: &str| SharedString::from(format!("{part}-{slug}"));
        let main = div()
            .id(id("first"))
            .h(px(40.))
            .pl(px(11.))
            .pr(px(if rank.is_some() { 5. } else { 12. }))
            .rounded(px(10.))
            .flex()
            .items_center()
            .gap(px(9.))
            .text_size(px(13.))
            .hover(|style| style.bg(rgb(RAISED_HOVER)))
            .children(rank.map(|rank| {
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(if live { accent } else { INK3 }))
                    .child((rank + 1).to_string())
            }))
            .child(logo(&self.assets, slug, 22.))
            .child(provider_display(slug));
        let remove = rank.map(|_| {
            press(
                div()
                    .id(id("remove"))
                    .size(px(28.))
                    .mr(px(6.))
                    .rounded(px(7.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .hover(|style| style.bg(rgb(RAISED_HOVER)))
                    .child(icon("\u{E711}", 9., INK3)),
                cx,
                move |this, _| this.presence.remove_priority(provider),
            )
        });
        div()
            .flex_none()
            .flex()
            .items_center()
            .rounded(px(10.))
            .bg(rgb(RAISED))
            .child(press(main, cx, move |this, _| {
                this.presence.put_first(provider);
            }))
            .children(remove)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        discord::{PresenceSnapshot, build_activity_with_type},
        events::{StepItem, StepStatus},
        state::Phase,
    };

    fn agent(phase: Phase) -> LiveAgentEntry {
        LiveAgentEntry {
            id: "1".into(),
            provider_slug: "codex".into(),
            provider_name: "OpenAI Codex".into(),
            project: "parser".into(),
            project_stack: Some("Rust".into()),
            current_file: Some("lexer.rs".into()),
            current_language: None,
            activity: "Editing files".into(),
            phase: phase.label().into(),
            agent: Some("gpt".into()),
            started_at_ms: 5,
            last_activity_ms: 9,
            active_tools_count: 1,
            steps: vec![
                StepItem {
                    title: "Read".into(),
                    status: StepStatus::Done,
                },
                StepItem {
                    title: "Fix the lexer".into(),
                    status: StepStatus::InProgress,
                },
            ],
        }
    }

    /// What the preview says, leaving out the blocks that stand for hidden text.
    fn said(parts: &[Part]) -> String {
        parts
            .iter()
            .filter_map(|part| match part {
                Part::Text(text) => Some(text.as_str()),
                Part::Hidden(_) => None,
            })
            .collect::<Vec<_>>()
            .join(" • ")
    }

    #[test]
    fn preview_text_matches_what_is_really_sent_for_every_privacy_choice() {
        for phase in [Phase::Thinking, Phase::RunningTools, Phase::Waiting] {
            for flags in 0..8 {
                let privacy = PrivacySettings {
                    share_reasoning: flags & 1 > 0,
                    show_project_names: flags & 2 > 0,
                    show_file_names: flags & 4 > 0,
                };
                let entry = agent(phase);
                let snapshot = PresenceSnapshot {
                    provider: Provider::Codex,
                    project: entry.project.clone(),
                    project_stack: entry.project_stack.clone(),
                    current_file: entry.current_file.clone(),
                    current_language: entry.current_language.clone(),
                    activity: entry.activity.clone(),
                    phase,
                    started_at_ms: entry.started_at_ms,
                    agent: entry.agent.clone(),
                    reasoning: None,
                    step_summary: StepSummary::from_steps(&entry.steps),
                };
                let sent =
                    serde_json::to_value(build_activity_with_type(&snapshot, &privacy, None))
                        .unwrap();
                let card = Card::from_agent(&entry, &privacy).unwrap();
                assert_eq!(
                    said(&card.details),
                    sent["details"],
                    "{phase:?} {privacy:?}"
                );
                assert_eq!(said(&card.state), sent["state"], "{phase:?} {privacy:?}");
            }
        }
    }

    #[test]
    fn stage_order_follows_the_list_and_shows_each_app_once() {
        let make = |slug: &str, phase: Phase, last: i64| LiveAgentEntry {
            provider_slug: slug.into(),
            last_activity_ms: last,
            ..agent(phase)
        };
        let active = [
            make("codex", Phase::RunningTools, 9),
            make("codex", Phase::RunningTools, 8),
            make("claude-code", Phase::Thinking, 10),
            make("t3-code", Phase::Waiting, 1),
        ];
        let slugs = |order: &[Provider]| {
            on_stage(&active, order)
                .iter()
                .map(|agent| agent.provider_slug.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(slugs(&[]), ["t3-code", "codex", "claude-code"]);
        assert_eq!(
            slugs(&[Provider::ClaudeCode]),
            ["claude-code", "t3-code", "codex"]
        );
    }

    #[test]
    fn dots_travel_the_whole_wire() {
        for y in [26., 200., 338.] {
            assert_eq!(wire(y, 0.), (4., y));
            let (x, end) = wire(y, 1.);
            assert!((x - 58.).abs() < 0.01 && (end - SOCKET).abs() < 0.01);
        }
        assert_eq!(clock(842_000), "14:02");
        assert_eq!(clock(4_300_000), "1:11:40");
    }
}
