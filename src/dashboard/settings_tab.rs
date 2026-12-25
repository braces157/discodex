//! Settings: the companion, how loud alerts are, and everything else.
use std::{os::windows::process::CommandExt, path::PathBuf};

use chrono::{Local, TimeZone};
use gpui::{
    AnyElement, BoxShadow, Div, FontWeight, IntoElement, Window, div, linear_color_stop,
    linear_gradient, point, prelude::*, px, rgb, rgba,
};

use super::{
    Dashboard,
    format::{count_of, format_relative_time, work_time},
    pixels::Sheet,
    theme::{provider_display, with_alpha},
    ui::{
        BLOCKED, Cx, INK, INK2, NEED_STRONG, SMALL, blend, button, figure, heading, note, press,
        section, segments, setting, switch, text_button,
    },
    worker::Worker,
};
use crate::{
    appearance::{THEMES, Theme},
    config::{AlertKind, AlertLevel},
    hud_pet::Animation,
    live_agents::AlertEvent,
};

const PEDESTAL: f32 = 236.;
const HERO_HEIGHT: f32 = 312.;
const LEVELS: [(AlertLevel, &str); 3] = [
    (AlertLevel::Sound, "Popup + sound"),
    (AlertLevel::Popup, "Popup"),
    (AlertLevel::Quiet, "Nothing"),
];
const MIN_RUNS: [(u64, &str); 3] = [(30, "30 sec"), (120, "2 min"), (600, "10 min")];
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Alerts since local midnight, oldest first.
fn today(events: Vec<AlertEvent>) -> Vec<AlertEvent> {
    let midnight = Local::now()
        .date_naive()
        .and_hms_opt(0, 0, 0)
        .and_then(|midnight| Local.from_local_datetime(&midnight).earliest())
        .map_or(0, |midnight| midnight.timestamp_millis());
    events
        .into_iter()
        .filter(|event| event.at_ms >= midnight)
        .collect()
}

fn describe(event: &AlertEvent, level: AlertLevel) -> String {
    let time = Local
        .timestamp_millis_opt(event.at_ms)
        .single()
        .map(|at| at.format("%-I:%M %p").to_string())
        .unwrap_or_default();
    let agent = provider_display(&event.provider_slug);
    let what = match event.kind {
        AlertKind::NeedsInput => format!("{agent} needed you"),
        AlertKind::Finished => format!("{agent} finished after {}", work_time(event.duration_ms)),
    };
    let how = match level {
        AlertLevel::Quiet => "quiet",
        AlertLevel::Popup => "popup",
        AlertLevel::Sound => "popup and sound",
    };
    format!("{time}, {what}: {how}")
}

/// Asks a fresh copy of the app for its report and opens it.
fn write_diagnostics(folder: Option<PathBuf>) -> Result<(), String> {
    let folder = folder.ok_or("the settings folder is missing")?;
    let report = std::env::current_exe()
        .and_then(|exe| {
            std::process::Command::new(exe)
                .arg("--diagnostics")
                .creation_flags(CREATE_NO_WINDOW)
                .output()
        })
        .map_err(|error| error.to_string())?;
    if !report.status.success() || report.stdout.is_empty() {
        return Err("the check didn't finish".into());
    }
    let path = folder.join("diagnostics.txt");
    std::fs::write(&path, report.stdout).map_err(|error| error.to_string())?;
    std::process::Command::new("notepad.exe")
        .arg(path)
        .spawn()
        .map(|_| ())
        .map_err(|error| error.to_string())
}

impl Dashboard {
    pub(super) fn settings_page(
        &mut self,
        room: f32,
        window: &mut Window,
        cx: &mut Cx<'_>,
    ) -> AnyElement {
        div()
            .child(self.companion_picker(room, window, cx))
            .child(self.alert_section(room, cx))
            .child(heading("Popup and window"))
            .child(self.window_settings(cx))
            .child(heading("General"))
            .child(self.general_settings(cx))
            .into_any_element()
    }

    fn companion_picker(&self, room: f32, window: &Window, cx: &mut Cx<'_>) -> Div {
        const GAP: f32 = 6.;
        let wide = room >= 600.;
        let picks = if wide { room - PEDESTAL - 20. } else { room };
        let card = ((picks - 4. * GAP) / 5.).floor();
        let chosen = self.theme();
        let mut grid = div()
            .w(px(picks))
            .flex()
            .flex_wrap()
            .content_start()
            .gap(px(GAP));
        for (index, theme) in THEMES.iter().enumerate() {
            let selected = theme.name == chosen.name;
            let pet = theme.companion();
            let shade = |amount: f32| rgb(blend(0x17171A, theme.accent, amount));
            let pick = div()
                .id(("theme", index))
                .w(px(card))
                .h(px((HERO_HEIGHT - 2. * GAP) / 3.))
                .rounded(px(10.))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(3.))
                .text_size(px(SMALL))
                .line_height(px(17.))
                .text_color(rgb(if selected { INK } else { INK2 }))
                .bg(shade(if selected { 0.24 } else { 0.07 }))
                .hover(|style| style.bg(shade(0.2)).text_color(rgb(INK)))
                .child(self.sprite(pet, Animation::Idle, 0.75, false, window))
                .child(pet.name());
            grid = grid.child(
                press(pick, cx, move |this, _| this.presence.set_theme(theme))
                    .when(selected, |pick| {
                        pick.border_2().border_color(rgb(theme.accent))
                    }),
            );
        }
        div()
            .flex()
            .gap(px(if wide { 20. } else { 14. }))
            .when(!wide, |hero| hero.flex_col())
            .child(self.pedestal(chosen, if wide { PEDESTAL } else { room }, window, cx))
            .child(grid)
    }

    fn pedestal(&self, theme: &Theme, width: f32, window: &Window, cx: &mut Cx<'_>) -> Div {
        let shown = self.companion();
        let pet = shown.unwrap_or_else(|| theme.companion());
        let size = self.sprite_size(2.75, window);
        let below = size.height - size.standing(self.pose);
        let detail = if shown.is_some() {
            format!("{}, {} theme", pet.species(), theme.name)
        } else {
            format!("Turned off, {} theme", theme.name)
        };
        let poses = [
            (Animation::Idle, "Idle"),
            (Animation::Running, "Work"),
            (Animation::Input, "Alert"),
            (Animation::Done, "Done"),
        ];
        div()
            .relative()
            .flex_none()
            .w(px(width))
            .h(px(HERO_HEIGHT))
            .overflow_hidden()
            .rounded(px(14.))
            .bg(linear_gradient(
                180.,
                linear_color_stop(rgb(0x1B1B20), 0.),
                linear_color_stop(rgb(0x151518), 1.),
            ))
            .flex()
            .flex_col()
            .items_center()
            .justify_end()
            .pb(px(13.))
            .child(
                div()
                    .absolute()
                    .left(px(width / 2. - 62.))
                    .top(px(150.))
                    .w(px(124.))
                    .h(px(50.))
                    .rounded_full()
                    .shadow(vec![BoxShadow {
                        color: rgba(with_alpha(theme.accent, 0x60)).into(),
                        offset: point(px(0.), px(0.)),
                        blur_radius: px(60.),
                        spread_radius: px(0.),
                    }]),
            )
            .child(
                div()
                    .relative()
                    .mb(px(-below))
                    .when(shown.is_none(), |pet| pet.opacity(0.3))
                    .child(self.sprite(pet, self.pose, 2.75, true, window)),
            )
            .child(
                div()
                    .w(px(158.))
                    .child(div().h(px(7.)).rounded_t(px(3.)).bg(rgb(theme.accent)))
                    .child(
                        div()
                            .h(px(5.))
                            .rounded_b(px(3.))
                            .bg(rgb(blend(0, theme.accent, 0.7))),
                    ),
            )
            .child(
                div()
                    .relative()
                    .mt(px(11.))
                    .text_size(px(22.))
                    .line_height(px(27.))
                    .font_weight(FontWeight::BOLD)
                    .child(pet.name()),
            )
            .child(note(detail).relative())
            .child(
                segments("pose", &poses, self.pose, cx, |this, pose, _| {
                    this.pose = pose;
                })
                .relative()
                .mt(px(11.)),
            )
    }

    fn alert_section(&self, room: f32, cx: &mut Cx<'_>) -> impl IntoElement + use<> {
        const TALL: f32 = 52.;
        let config = &self.presence.config;
        let accent = self.theme().accent;
        let events = today(self.live.alert_history());
        let levels: Vec<AlertLevel> = events
            .iter()
            .map(|event| config.alert_level_for(event.kind, event.duration_ms))
            .collect();
        let shown = levels
            .iter()
            .filter(|level| **level > AlertLevel::Quiet)
            .count();
        let loud = levels
            .iter()
            .filter(|level| **level == AlertLevel::Sound)
            .count();
        let hovered = self.hovered_alert.filter(|index| *index < events.len());
        let text = match hovered {
            Some(index) => describe(&events[index], levels[index]),
            None if events.is_empty() => {
                "This fills in when agents finish or need you today.".to_owned()
            }
            None => {
                let sound = match loud {
                    0 => "None make a sound.".to_owned(),
                    1 => "1 makes a sound.".to_owned(),
                    loud => format!("{loud} make a sound."),
                };
                let happened = count_of(events.len(), "thing happened", "things happened");
                format!("{happened}. {sound}")
            }
        };
        let count = events.len().max(1) as f32;
        let gap = if events.len() > 60 { 1. } else { 3. };
        let pitch = ((room + gap) / count).min(26.);
        let mut sheet = Sheet::default();
        for (index, (event, level)) in events.iter().zip(&levels).enumerate() {
            let color = match (level, event.kind) {
                (AlertLevel::Quiet, _) => 0xFFFFFF22,
                (_, AlertKind::NeedsInput) => with_alpha(NEED_STRONG, 0xFF),
                _ => with_alpha(accent, 0xFF),
            };
            for block in 0..=*level as usize {
                let y = TALL - (block + 1) as f32 * 17. + 3.;
                let x = index as f32 * pitch;
                sheet.rounded(x, y, (pitch - gap).max(1.), 14., color, 2.);
            }
        }
        let total = events.len();
        let chart = (total > 0).then(|| {
            self.pointer_area("alerts", room, TALL, cx, move |this, at| {
                let next = at
                    .map(|at| (at.x / pitch) as usize)
                    .filter(|index| *index < total);
                std::mem::replace(&mut this.hovered_alert, next) != next
            })
            .child(sheet.element(room, TALL))
        });
        let key = |height: f32, color: u32, label: &'static str| {
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(div().w(px(9.)).h(px(height)).rounded(px(2.)).bg(rgb(color)))
                .child(label)
        };
        let legend = (total > 0).then(|| {
            div()
                .mt(px(8.))
                .flex()
                .flex_wrap()
                .gap_x(px(16.))
                .gap_y(px(4.))
                .text_size(px(SMALL))
                .text_color(rgb(INK2))
                .child(key(4., 0x55555C, "Quiet"))
                .child(key(9., accent, "Popup"))
                .child(key(14., accent, "Popup and sound"))
                .child(key(9., NEED_STRONG, "Needs you"))
        });
        let minimum = config.notifications.min_duration_secs;
        let custom = (!MIN_RUNS.iter().any(|(seconds, _)| *seconds == minimum))
            .then(|| format!("Now {}", work_time(minimum * 1_000)).into());
        section()
            .child(figure(count_of(
                shown,
                "interruption today",
                "interruptions today",
            )))
            .child(note(text).mb(px(12.)))
            .children(chart)
            .children(legend)
            .child(
                setting(
                    "When an agent needs you",
                    None,
                    true,
                    segments(
                        "alert-input",
                        &LEVELS,
                        config.alert_level(AlertKind::NeedsInput),
                        cx,
                        |this, level, _| this.presence.set_alert(AlertKind::NeedsInput, level),
                    ),
                )
                .mt(px(8.)),
            )
            .child(setting(
                "When a run finishes",
                None,
                false,
                segments(
                    "alert-finished",
                    &LEVELS,
                    config.alert_level(AlertKind::Finished),
                    cx,
                    |this, level, _| this.presence.set_alert(AlertKind::Finished, level),
                ),
            ))
            .child(setting(
                "Only runs longer than",
                custom,
                false,
                segments(
                    "alert-minimum",
                    &MIN_RUNS,
                    minimum,
                    cx,
                    |this, seconds, _| {
                        let seconds = i64::try_from(seconds).unwrap_or(30);
                        this.presence
                            .set("notifications", "min_duration_secs", seconds);
                    },
                ),
            ))
    }

    fn window_settings(&self, cx: &mut Cx<'_>) -> impl IntoElement + use<> {
        let config = &self.presence.config;
        let accent = self.theme().accent;
        let bar = config.hud.enabled;
        let pet = self.companion().is_some();
        let moves = config.animate_window;
        div()
            .child(setting(
                "Show the bar at the top of the screen",
                None,
                true,
                switch("bar", bar, accent, cx, move |this, _| {
                    this.presence.set("hud", "enabled", !bar);
                }),
            ))
            .child(setting(
                "Show my companion",
                None,
                false,
                switch("pet", pet, accent, cx, move |this, _| {
                    this.presence
                        .set("hud", "pet", if pet { "off" } else { "auto" });
                }),
            ))
            .child(setting(
                "Animate this window",
                (!self.system_motion).then(|| "Animations are off in Windows Settings".into()),
                false,
                switch("animate", moves, accent, cx, move |this, _| {
                    this.presence.set("", "animate_window", !moves);
                }),
            ))
    }

    fn general_settings(&self, cx: &mut Cx<'_>) -> impl IntoElement + use<> {
        let config = &self.presence.config;
        let accent = self.theme().accent;
        let boot = config.start_with_windows;
        let detect = config.foreground_detection;
        div()
            .child(setting(
                "Start with Windows",
                None,
                true,
                switch("boot", boot, accent, cx, move |this, _| {
                    this.start_with_windows(!boot)
                }),
            ))
            .child(setting(
                "Detect the AI app I'm using",
                Some("Shows apps like Cursor on Discord while you use them".into()),
                false,
                switch("detect", detect, accent, cx, move |this, _| {
                    this.presence.set("", "foreground_detection", !detect);
                }),
            ))
            .child(setting(
                "Model prices",
                Some("Used to estimate cost".into()),
                false,
                button("prices", "Edit", cx, |this, _| this.edit_prices()),
            ))
            .child(self.saved_history(cx))
            .child(setting(
                "Settings file",
                Some("For everything that isn't on this page".into()),
                false,
                button("settings-file", "Open", cx, |this, _| {
                    this.open_settings_file()
                }),
            ))
            .child(setting(
                "Something not working?",
                None,
                false,
                button("diagnostics", "Run diagnostics", cx, |this, cx| {
                    this.run_diagnostics(cx)
                }),
            ))
    }

    fn saved_history(&self, cx: &mut Cx<'_>) -> Div {
        let saved = self.bundle.as_ref().map(|bundle| &bundle.all.archive);
        let count = saved.map_or(0, |saved| saved.saved_sessions);
        if self.confirm_purge {
            return setting(
                "Clear the saved history?",
                Some("Sessions whose logs are gone can't be brought back".into()),
                false,
                div()
                    .flex_none()
                    .flex()
                    .gap(px(8.))
                    .child(button("keep", "Keep it", cx, |this, _| {
                        this.confirm_purge = false
                    }))
                    .child(
                        button("purge", "Clear", cx, |this, _| {
                            this.run_archive_action(Worker::purge_archive);
                        })
                        .text_color(rgb(BLOCKED)),
                    ),
            );
        }
        let detail = match saved.and_then(|saved| saved.last_saved_at_ms) {
            Some(at) if count > 0 => format!(
                "{} on this PC, saved {}",
                count_of(count, "session", "sessions"),
                format_relative_time(at, crate::now_ms()).to_lowercase()
            ),
            _ => "Keeps your numbers when an agent deletes its logs".into(),
        };
        setting(
            "Saved history",
            Some(detail.into()),
            false,
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(8.))
                .when(count > 0, |row| {
                    row.child(text_button("clear", "Clear", cx, |this, _| {
                        this.confirm_purge = true;
                    }))
                })
                .child(button("save", "Save now", cx, |this, _| {
                    this.run_archive_action(Worker::save_snapshot);
                })),
        )
    }

    /// The tray keeps Windows in step with this setting, unless it isn't running.
    fn start_with_windows(&mut self, on: bool) {
        self.presence.set("", "start_with_windows", on);
        if !self.tray_running
            && self.presence.error.is_none()
            && let Err(error) = crate::config::set_start_with_windows(on)
        {
            self.say(format!("Windows didn't accept the change. {error}"));
        }
    }

    fn run_diagnostics(&mut self, cx: &mut Cx<'_>) {
        self.pinned = true;
        self.say("Checking…");
        let folder = self
            .presence
            .config_path
            .as_ref()
            .and_then(|path| path.parent())
            .map(PathBuf::from);
        let report = cx
            .background_executor()
            .spawn(async move { write_diagnostics(folder) });
        cx.spawn(async move |this, cx| {
            let result = report.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(()) => this.toast = None,
                    Err(error) => this.say(format!("Couldn't run the check: {error}.")),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alert_history_only_counts_today_and_reads_as_a_sentence() {
        let event = |at_ms, kind| AlertEvent {
            at_ms,
            kind,
            provider_slug: "codex".into(),
            project: "parser".into(),
            duration_ms: 180_000,
        };
        let now = crate::now_ms();
        let two_days = 2 * 24 * 3_600_000;
        let kept = today(vec![
            event(now - two_days, AlertKind::Finished),
            event(now, AlertKind::NeedsInput),
        ]);
        assert_eq!(kept.len(), 1);
        assert!(describe(&kept[0], AlertLevel::Popup).ends_with("Codex needed you: popup"));
        assert!(
            describe(&event(now, AlertKind::Finished), AlertLevel::Quiet)
                .ends_with("Codex finished after 3m: quiet")
        );
    }
}
