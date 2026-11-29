#[cfg(windows)]
use std::os::windows::fs::OpenOptionsExt;
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};

use gpui::{Context, FontWeight, IntoElement, ObjectFit, div, img, prelude::*, px, rgb, rgba};

use super::{
    Action, Dashboard,
    controls::chip_button,
    theme::{
        ACCENT_AMBER, ACCENT_AMBER_BORDER, ACCENT_AMBER_SOFT, ACCENT_COST, ACCENT_ERR,
        ACCENT_ERR_BORDER, ACCENT_ERR_SOFT, ACCENT_LIME, ACCENT_LIME_BORDER, ACCENT_LIME_SOFT,
        ACCENT_POS, ACCENT_POS_BORDER, ACCENT_POS_SOFT, Assets, BG_ELEVATED, BG_HOVER, BG_RECESSED,
        BG_ROW_HOVER, BG_SURFACE, BORDER_STRONG, BORDER_SUBTLE, FONT_ICON, FONT_MONO, TEXT_MUTED,
        TEXT_PRIMARY, TEXT_SECONDARY, with_alpha,
    },
};
use crate::{config::AppConfig, provider::Provider};

#[derive(Debug, Clone)]
pub struct PresenceSettingsState {
    pub config_path: Option<PathBuf>,
    pub config: AppConfig,
    pub notice: Option<String>,
    pub error: Option<String>,
    config_mtime: Option<SystemTime>,
}

impl PresenceSettingsState {
    pub fn load() -> Self {
        match AppConfig::path() {
            Ok(path) => {
                let mtime = file_mtime(&path);
                let (config, error) = if path.exists() {
                    match AppConfig::load(&path) {
                        Ok(cfg) => (cfg, None),
                        Err(err) => (
                            AppConfig::default(),
                            Some(format!("Could not read config.toml: {err}")),
                        ),
                    }
                } else {
                    (AppConfig::default(), None)
                };
                Self {
                    config_path: Some(path),
                    config,
                    notice: None,
                    error,
                    config_mtime: mtime,
                }
            }
            Err(err) => Self {
                config_path: None,
                config: AppConfig::default(),
                notice: None,
                error: Some(format!("Could not locate config.toml: {err}")),
                config_mtime: None,
            },
        }
    }

    pub fn poll_disk_changes(&mut self) -> bool {
        let Some(path) = &self.config_path else {
            return false;
        };
        let mtime = file_mtime(path);
        if mtime == self.config_mtime {
            return false;
        }
        self.reload_from_disk();
        true
    }

    pub fn reload_from_disk(&mut self) {
        let Some(path) = &self.config_path else {
            return;
        };
        self.config_mtime = file_mtime(path);
        if !path.exists() {
            self.error = None;
            return;
        }
        match AppConfig::load(path) {
            Ok(cfg) => {
                self.config = cfg;
                self.error = None;
            }
            Err(err) => {
                self.error = Some(format!("Could not reload config.toml: {err}"));
            }
        }
    }

    pub fn set_dual_presence(&mut self, enabled: bool) {
        self.patch_and_persist(|table, current| {
            if current.dual_presence == enabled {
                return None;
            }
            table.insert("dual_presence".into(), toml::Value::Boolean(enabled));
            Some(if enabled {
                "Dual presence enabled.".into()
            } else {
                "Switched to single presence.".into()
            })
        });
    }

    pub fn add_priority(&mut self, provider: Provider) {
        self.patch_and_persist(|table, current| {
            let mut order = current.priority_providers();
            if order.contains(&provider) {
                return None;
            }
            order.push(provider);
            table.insert("provider_priority".into(), Self::slug_array(&order));
            Some(format!(
                "Added {} to priority list.",
                provider.display_name()
            ))
        });
    }

    pub fn remove_priority(&mut self, provider: Provider) {
        self.patch_and_persist(|table, current| {
            let mut order = current.priority_providers();
            let before = order.len();
            order.retain(|&item| item != provider);
            if order.len() == before {
                return None;
            }
            table.insert("provider_priority".into(), Self::slug_array(&order));
            Some(format!(
                "Removed {} from priority list.",
                provider.display_name()
            ))
        });
    }

    pub fn move_priority(&mut self, provider: Provider, delta: isize) {
        self.patch_and_persist(|table, current| {
            let mut order = current.priority_providers();
            let idx = order.iter().position(|&item| item == provider)?;
            let target = idx as isize + delta;
            if target < 0 || target as usize >= order.len() {
                return None;
            }
            order.swap(idx, target as usize);
            table.insert("provider_priority".into(), Self::slug_array(&order));
            Some(format!(
                "Moved {} to #{}.",
                provider.display_name(),
                target + 1
            ))
        });
    }

    pub fn clear_priority(&mut self) {
        self.patch_and_persist(|table, current| {
            if current.provider_priority.is_empty() {
                return None;
            }
            table.insert("provider_priority".into(), toml::Value::Array(Vec::new()));
            Some("Reset priority to automatic order.".into())
        });
    }

    pub fn open_config(&mut self) {
        let Some(path) = &self.config_path else {
            self.error = Some("Cannot locate %APPDATA%\\Discodex\\config.toml.".into());
            return;
        };
        if let Err(err) = ensure_config_file_without_privacy_defaults(path) {
            self.error = Some(format!("Could not create config.toml: {err}"));
            return;
        }
        match std::process::Command::new("notepad.exe").arg(path).spawn() {
            Ok(_) => {
                self.error = None;
                self.notice = Some(
                    "Opened config.toml in Notepad. Save after setting secondary_discord_application_id."
                        .into(),
                );
            }
            Err(err) => {
                self.error = Some(format!("Could not open Notepad: {err}"));
            }
        }
    }

    fn slug_array(order: &[Provider]) -> toml::Value {
        toml::Value::Array(
            order
                .iter()
                .map(|provider| toml::Value::String(provider.logo_slug().to_string()))
                .collect(),
        )
    }

    /// Exclusively opens `config.toml` across the full read-modify-write cycle,
    /// applies `mutate` against the freshly parsed table and `AppConfig`
    /// without synthesizing omitted privacy keys, persists in place while
    /// holding exclusive access, and updates `self.config` only after success.
    fn patch_and_persist(
        &mut self,
        mutate: impl FnOnce(&mut toml::Table, &AppConfig) -> Option<String>,
    ) {
        let Some(path) = self.config_path.clone() else {
            self.error = Some("Cannot save: config.toml path unavailable.".into());
            return;
        };
        if let Some(parent) = path.parent()
            && let Err(err) = fs::create_dir_all(parent)
        {
            self.error = Some(format!("Could not create config directory: {err}"));
            return;
        }

        let (mut file, created) = match open_exclusive(&path, false) {
            Ok(file) => (file, false),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                match open_exclusive(&path, true) {
                    Ok(file) => (file, true),
                    Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                        match open_exclusive(&path, false) {
                            Ok(file) => (file, false),
                            Err(err) => {
                                self.error =
                                    Some(format!("Could not open config.toml exclusively: {err}"));
                                return;
                            }
                        }
                    }
                    Err(err) => {
                        self.error =
                            Some(format!("Could not create config.toml exclusively: {err}"));
                        return;
                    }
                }
            }
            Err(err) => {
                self.error = Some(format!("Could not open config.toml exclusively: {err}"));
                return;
            }
        };

        let mut raw = String::new();
        if let Err(err) = file.read_to_string(&mut raw) {
            drop(file);
            if created {
                let _ = fs::remove_file(&path);
            }
            self.error = Some(format!("Could not read config.toml: {err}"));
            return;
        }

        let (mut table, current) = if raw.trim().is_empty() {
            (toml::Table::new(), AppConfig::default())
        } else {
            let table = match toml::from_str::<toml::Table>(&raw) {
                Ok(parsed) => parsed,
                Err(err) => {
                    self.error = Some(format!(
                        "Could not parse config.toml; fix syntax before editing Presence settings: {err}"
                    ));
                    return;
                }
            };
            let current = match toml::from_str::<AppConfig>(&raw) {
                Ok(cfg) => cfg,
                Err(err) => {
                    self.error = Some(format!(
                        "Could not load config.toml; fix invalid values before editing Presence settings: {err}"
                    ));
                    return;
                }
            };
            (table, current)
        };

        let Some(message) = mutate(&mut table, &current) else {
            drop(file);
            if created {
                let _ = fs::remove_file(&path);
            }
            self.config = current;
            self.config_mtime = file_mtime(&path);
            self.error = None;
            return;
        };

        let serialized = match toml::to_string_pretty(&table) {
            Ok(text) => text,
            Err(err) => {
                drop(file);
                if created {
                    let _ = fs::remove_file(&path);
                }
                self.error = Some(format!("Could not serialize config.toml: {err}"));
                return;
            }
        };
        let candidate: AppConfig = match toml::from_str(&serialized) {
            Ok(cfg) => cfg,
            Err(err) => {
                drop(file);
                if created {
                    let _ = fs::remove_file(&path);
                }
                self.error = Some(format!("Invalid config.toml after update: {err}"));
                return;
            }
        };
        if let Err(err) = file
            .seek(SeekFrom::Start(0))
            .and_then(|_| file.write_all(serialized.as_bytes()))
            .and_then(|_| file.set_len(serialized.len() as u64))
            .and_then(|_| file.flush())
        {
            drop(file);
            if created {
                let _ = fs::remove_file(&path);
            }
            self.error = Some(format!("Could not save config.toml: {err}"));
            return;
        }
        drop(file);

        self.config = candidate;
        self.config_mtime = file_mtime(&path);
        self.error = None;
        self.notice = Some(message);
    }
}

fn open_exclusive(path: &Path, create_new: bool) -> io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.read(true).write(true);
    if create_new {
        opts.create_new(true);
    }
    #[cfg(windows)]
    opts.share_mode(0);

    let file = opts.open(path)?;
    #[cfg(not(windows))]
    file.lock()?;
    Ok(file)
}

fn ensure_config_file_without_privacy_defaults(path: &Path) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(windows)]
    opts.share_mode(0);

    match opts.open(path) {
        Ok(mut file) => {
            file.write_all(
                b"# Discodex configuration\n# Add optional overrides such as secondary_discord_application_id below.\n",
            )?;
            file.flush()
        }
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(err) => Err(err),
    }
}

fn file_mtime(path: &PathBuf) -> Option<SystemTime> {
    fs::metadata(path).ok()?.modified().ok()
}

pub fn render_presence_panel(
    state: &PresenceSettingsState,
    assets: &Assets,
    is_wide: bool,
    cx: &mut Context<Dashboard>,
) -> impl IntoElement + use<> {
    let slots = state.config.effective_discord_application_ids();
    let dual_enabled = state.config.dual_presence;
    let has_secondary_id = state
        .config
        .effective_secondary_discord_application_id()
        .is_some();
    let prioritized = state.config.priority_providers();
    let remaining: Vec<Provider> = Provider::ALL
        .into_iter()
        .filter(|provider| !prioritized.contains(provider))
        .collect();

    let dual_card = render_dual_card(dual_enabled, has_secondary_id, slots.len(), cx);
    let priority_card = render_priority_card(&prioritized, dual_enabled, assets, cx);
    let catalog_card = render_catalog_card(&remaining, assets, cx);

    let error_banner = state.error.clone().map(|err| {
        div()
            .bg(rgba(ACCENT_ERR_SOFT))
            .border_1()
            .border_color(rgba(ACCENT_ERR_BORDER))
            .rounded(px(9.))
            .px(px(11.))
            .py(px(8.))
            .text_size(px(11.5))
            .text_color(rgb(ACCENT_ERR))
            .child(err)
    });

    let notice_banner = state.notice.clone().map(|msg| {
        div()
            .bg(rgba(ACCENT_LIME_SOFT))
            .border_1()
            .border_color(rgba(ACCENT_LIME_BORDER))
            .rounded(px(8.))
            .px(px(10.))
            .py(px(7.))
            .text_size(px(11.))
            .text_color(rgb(ACCENT_LIME))
            .child(msg)
    });

    let content = if is_wide {
        div()
            .flex()
            .items_start()
            .gap(px(12.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(dual_card)
                    .child(priority_card),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(catalog_card),
            )
            .into_any_element()
    } else {
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(dual_card)
            .child(priority_card)
            .child(catalog_card)
            .into_any_element()
    };

    div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .children(error_banner)
        .children(notice_banner)
        .child(content)
}

fn render_dual_card(
    dual_enabled: bool,
    has_secondary_id: bool,
    active_slots: usize,
    cx: &mut Context<Dashboard>,
) -> impl IntoElement + use<> {
    let (badge_label, badge_text, badge_bg, badge_border) = if dual_enabled && has_secondary_id {
        (
            format!("{active_slots} Slots Ready"),
            ACCENT_POS,
            ACCENT_POS_SOFT,
            ACCENT_POS_BORDER,
        )
    } else if dual_enabled {
        (
            "1 Slot • Needs 2nd App ID".to_string(),
            ACCENT_AMBER,
            ACCENT_AMBER_SOFT,
            ACCENT_AMBER_BORDER,
        )
    } else {
        (
            "1 Slot (Single)".to_string(),
            TEXT_SECONDARY,
            with_alpha(BG_ELEVATED, 0xFF),
            BORDER_SUBTLE,
        )
    };

    let helper_text = if dual_enabled && !has_secondary_id {
        "Discord merges activities that share one Application ID. Create a 2nd Discord app at discord.com/developers/applications and set secondary_discord_application_id in config.toml."
    } else if dual_enabled {
        "Slot #1 and Slot #2 use distinct Discord Application IDs. Your top 2 active apps appear simultaneously on your Discord profile."
    } else {
        "Single-presence mode is active. Switch to 2 Apps to display two simultaneous Discord Rich Presences."
    };

    div()
        .bg(rgb(BG_SURFACE))
        .border_1()
        .border_color(rgba(BORDER_SUBTLE))
        .rounded(px(10.))
        .p(px(12.))
        .flex()
        .flex_col()
        .gap(px(10.))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(TEXT_PRIMARY))
                        .child("Simultaneous Presences"),
                )
                .child(
                    div()
                        .px(px(8.))
                        .py(px(3.))
                        .rounded(px(99.))
                        .bg(rgba(badge_bg))
                        .border_1()
                        .border_color(rgba(badge_border))
                        .text_size(px(10.5))
                        .font_family(FONT_MONO)
                        .text_color(rgb(badge_text))
                        .child(badge_label),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(
                    div()
                        .bg(rgb(BG_RECESSED))
                        .border_1()
                        .border_color(rgba(BORDER_SUBTLE))
                        .rounded(px(8.))
                        .p(px(3.))
                        .flex()
                        .gap(px(3.))
                        .child(mode_pill(
                            "dual-off",
                            "1 App",
                            !dual_enabled,
                            Action::SetDualPresence(false),
                            cx,
                        ))
                        .child(mode_pill(
                            "dual-on",
                            "2 Apps",
                            dual_enabled,
                            Action::SetDualPresence(true),
                            cx,
                        )),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .child(chip_button(
                            "open-presence-config",
                            "Open Config",
                            false,
                            Action::OpenPresenceConfig,
                            cx,
                        ))
                        .child(chip_button(
                            "reload-presence-config",
                            "Reload",
                            false,
                            Action::ReloadPresenceConfig,
                            cx,
                        )),
                ),
        )
        .child(
            div()
                .text_size(px(11.))
                .text_color(rgb(TEXT_SECONDARY))
                .child(helper_text),
        )
}

fn render_priority_card(
    prioritized: &[Provider],
    dual_enabled: bool,
    assets: &Assets,
    cx: &mut Context<Dashboard>,
) -> impl IntoElement + use<> {
    let count_label = if prioritized.is_empty() {
        "Automatic".to_string()
    } else {
        format!("{} pinned", prioritized.len())
    };

    let list_el = if prioritized.is_empty() {
        div()
            .bg(rgb(BG_RECESSED))
            .border_1()
            .border_color(rgba(BORDER_SUBTLE))
            .rounded(px(8.))
            .p(px(12.))
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(
                div()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(TEXT_PRIMARY))
                    .child("Using automatic priority"),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(TEXT_MUTED))
                    .child("Active apps are ordered by T3 Code, then running tools, then most recent activity. Pick apps from the list to pin your own display priority."),
            )
            .into_any_element()
    } else {
        let total = prioritized.len();
        div()
            .flex()
            .flex_col()
            .gap(px(5.))
            .children(prioritized.iter().enumerate().map(|(index, &provider)| {
                render_priority_row(index, total, provider, dual_enabled, assets, cx)
            }))
            .into_any_element()
    };

    div()
        .bg(rgb(BG_SURFACE))
        .border_1()
        .border_color(rgba(BORDER_SUBTLE))
        .rounded(px(10.))
        .p(px(12.))
        .flex()
        .flex_col()
        .gap(px(9.))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(7.))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(TEXT_PRIMARY))
                                .child("Display Priority"),
                        )
                        .child(
                            div()
                                .px(px(6.))
                                .py(px(2.))
                                .rounded(px(6.))
                                .bg(rgb(BG_ELEVATED))
                                .text_size(px(10.5))
                                .font_family(FONT_MONO)
                                .text_color(rgb(TEXT_SECONDARY))
                                .child(count_label),
                        ),
                )
                .when(!prioritized.is_empty(), |hdr| {
                    hdr.child(chip_button(
                        "clear-priority",
                        "Reset Auto",
                        false,
                        Action::ClearPriorityProviders,
                        cx,
                    ))
                }),
        )
        .child(
            div()
                .text_size(px(11.))
                .text_color(rgb(TEXT_MUTED))
                .child(if dual_enabled {
                    "Top active apps fill Slot #1 (Primary) and Slot #2 (Secondary). Unlisted apps follow automatically."
                } else {
                    "Top active app fills your Discord presence. Unlisted apps follow automatically."
                }),
        )
        .child(list_el)
}

fn render_priority_row(
    index: usize,
    total: usize,
    provider: Provider,
    dual_enabled: bool,
    assets: &Assets,
    cx: &mut Context<Dashboard>,
) -> impl IntoElement + use<> {
    let (rank_color, rank_bg, rank_border) = match index {
        0 => (ACCENT_LIME, ACCENT_LIME_SOFT, ACCENT_LIME_BORDER),
        1 if dual_enabled => (
            ACCENT_COST,
            with_alpha(ACCENT_COST, 0x18),
            with_alpha(ACCENT_COST, 0x38),
        ),
        _ => (TEXT_MUTED, with_alpha(BG_ELEVATED, 0xFF), BORDER_SUBTLE),
    };
    let can_up = index > 0;
    let can_down = index + 1 < total;
    let slug = provider.logo_slug();
    let icon = assets.provider_icon(slug);
    let mode_tag = if provider.has_session_tracking() {
        "Session"
    } else {
        "Session / Focus"
    };

    div()
        .id(("priority-row", index))
        .bg(rgb(BG_RECESSED))
        .border_1()
        .border_color(rgba(BORDER_SUBTLE))
        .rounded(px(8.))
        .px(px(9.))
        .py(px(6.))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.))
        .hover(|style| style.bg(rgba(BG_ROW_HOVER)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .w(px(28.))
                        .py(px(2.))
                        .rounded(px(5.))
                        .bg(rgba(rank_bg))
                        .border_1()
                        .border_color(rgba(rank_border))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(10.5))
                        .font_family(FONT_MONO)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(rank_color))
                        .child(format!("#{}", index + 1)),
                )
                .when_some(icon, |row, image| {
                    row.child(
                        img(image)
                            .size(px(16.))
                            .rounded(px(4.))
                            .object_fit(ObjectFit::Contain),
                    )
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(TEXT_PRIMARY))
                        .child(provider.display_name()),
                )
                .child(
                    div()
                        .text_size(px(10.))
                        .text_color(rgb(TEXT_MUTED))
                        .child(mode_tag),
                ),
        )
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(3.))
                .child(row_action_button(
                    ("prio-up", index),
                    "\u{E74A}",
                    can_up,
                    Action::MovePriorityProvider(provider, -1),
                    cx,
                ))
                .child(row_action_button(
                    ("prio-down", index),
                    "\u{E74B}",
                    can_down,
                    Action::MovePriorityProvider(provider, 1),
                    cx,
                ))
                .child(row_action_button(
                    ("prio-del", index),
                    "\u{E711}",
                    true,
                    Action::RemovePriorityProvider(provider),
                    cx,
                )),
        )
}

fn render_catalog_card(
    remaining: &[Provider],
    assets: &Assets,
    cx: &mut Context<Dashboard>,
) -> impl IntoElement + use<> {
    div()
        .bg(rgb(BG_SURFACE))
        .border_1()
        .border_color(rgba(BORDER_SUBTLE))
        .rounded(px(10.))
        .p(px(12.))
        .flex()
        .flex_col()
        .gap(px(9.))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(TEXT_PRIMARY))
                        .child("Add Apps to Priority"),
                )
                .child(
                    div()
                        .text_size(px(10.5))
                        .font_family(FONT_MONO)
                        .text_color(rgb(TEXT_MUTED))
                        .child(format!("{} available", remaining.len())),
                ),
        )
        .child(if remaining.is_empty() {
            div()
                .text_size(px(11.))
                .text_color(rgb(TEXT_MUTED))
                .child("All supported apps are in your priority list.")
                .into_any_element()
        } else {
            div()
                .flex()
                .flex_wrap()
                .gap(px(6.))
                .children(remaining.iter().enumerate().map(|(index, &provider)| {
                    let icon = assets.provider_icon(provider.logo_slug());
                    div()
                        .id(("add-provider", index))
                        .px(px(8.))
                        .py(px(5.))
                        .rounded(px(7.))
                        .bg(rgb(BG_RECESSED))
                        .border_1()
                        .border_color(rgba(BORDER_SUBTLE))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .hover(|style| style.bg(rgba(BG_HOVER)).border_color(rgba(BORDER_STRONG)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.act(Action::AddPriorityProvider(provider), cx);
                        }))
                        .when_some(icon, |chip, image| {
                            chip.child(
                                img(image)
                                    .size(px(14.))
                                    .rounded(px(3.))
                                    .object_fit(ObjectFit::Contain),
                            )
                        })
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(rgb(TEXT_PRIMARY))
                                .child(provider.display_name()),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .font_family(FONT_MONO)
                                .text_color(rgb(TEXT_MUTED))
                                .child("+"),
                        )
                }))
                .into_any_element()
        })
}

fn mode_pill(
    id: &'static str,
    label: &'static str,
    selected: bool,
    action: Action,
    cx: &mut Context<Dashboard>,
) -> impl IntoElement + use<> {
    div()
        .id(id)
        .px(px(10.))
        .py(px(4.))
        .rounded(px(6.))
        .cursor_pointer()
        .text_size(px(11.5))
        .font_weight(if selected {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::MEDIUM
        })
        .border_1()
        .border_color(rgba(if selected { BORDER_STRONG } else { 0x00000000 }))
        .bg(if selected {
            rgba(with_alpha(BG_ELEVATED, 0xFF))
        } else {
            rgba(0x00000000)
        })
        .text_color(rgb(if selected {
            TEXT_PRIMARY
        } else {
            TEXT_SECONDARY
        }))
        .hover(move |style| {
            if selected {
                style
            } else {
                style.bg(rgba(BG_HOVER)).text_color(rgb(TEXT_PRIMARY))
            }
        })
        .on_click(cx.listener(move |this, _, _, cx| {
            this.act(action.clone(), cx);
        }))
        .child(label)
}

fn row_action_button(
    id: (&'static str, usize),
    glyph: &'static str,
    enabled: bool,
    action: Action,
    cx: &mut Context<Dashboard>,
) -> impl IntoElement + use<> {
    let base = div()
        .id(id)
        .size(px(22.))
        .rounded(px(5.))
        .flex()
        .items_center()
        .justify_center()
        .font_family(FONT_ICON)
        .text_size(px(10.))
        .text_color(rgb(if enabled { TEXT_SECONDARY } else { 0x3F3F46 }))
        .child(glyph);

    if enabled {
        base.cursor_pointer()
            .hover(|style| style.bg(rgba(BG_HOVER)).text_color(rgb(TEXT_PRIMARY)))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.act(action.clone(), cx);
            }))
    } else {
        base
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_state(name: &str) -> (PresenceSettingsState, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "discodex-presence-ui-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        let state = PresenceSettingsState {
            config_path: Some(path.clone()),
            config: AppConfig::default(),
            notice: None,
            error: None,
            config_mtime: None,
        };
        (state, dir)
    }

    #[test]
    fn priority_mutations_persist_order_and_dual_toggle_to_config() {
        let (mut state, dir) = temp_state("mutations");
        state.add_priority(Provider::Codex);
        state.add_priority(Provider::ClaudeCode);
        state.add_priority(Provider::T3Code);
        state.move_priority(Provider::T3Code, -1);
        assert_eq!(
            state.config.priority_providers(),
            vec![Provider::Codex, Provider::T3Code, Provider::ClaudeCode]
        );
        state.remove_priority(Provider::Codex);
        assert_eq!(
            state.config.priority_providers(),
            vec![Provider::T3Code, Provider::ClaudeCode]
        );
        state.set_dual_presence(false);

        let reloaded = AppConfig::load(state.config_path.as_ref().unwrap()).unwrap();
        assert!(!reloaded.dual_presence);
        assert_eq!(
            reloaded.priority_providers(),
            vec![Provider::T3Code, Provider::ClaudeCode]
        );

        state.clear_priority();
        assert!(state.config.priority_providers().is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn presence_writes_preserve_omitted_privacy_keys_external_edits_and_reject_corrupt_toml() {
        let (mut state, dir) = temp_state("privacy-preserve");
        let path = state.config_path.clone().unwrap();

        // Partial config omits privacy keys; Presence edits must not synthesize them.
        fs::write(&path, "enabled = true\n").unwrap();
        state.add_priority(Provider::ZCode);
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains("show_project_names"), "{text}");
        assert!(!text.contains("show_file_names"), "{text}");
        assert!(!text.contains("share_reasoning"), "{text}");

        // External priority edit on disk must not be overwritten by stale in-memory priority.
        fs::write(
            &path,
            "enabled = true\nprovider_priority = [\"claude-code\", \"codex\"]\n[privacy]\nshow_project_names = false\n",
        )
        .unwrap();
        state.add_priority(Provider::ZCode);
        let reloaded = AppConfig::load(&path).unwrap();
        assert_eq!(
            reloaded.priority_providers(),
            vec![Provider::ClaudeCode, Provider::Codex, Provider::ZCode]
        );
        assert!(!reloaded.privacy.show_project_names);

        // Concurrent open handle on Windows blocks exclusive read-modify-write instead of clobbering.
        #[cfg(windows)]
        {
            let held = OpenOptions::new()
                .read(true)
                .write(true)
                .open(&path)
                .unwrap();
            state.set_dual_presence(false);
            assert!(state.error.is_some());
            assert!(state.config.dual_presence);
            drop(held);
        }

        // External edit disables project names while in-memory state still has true.
        state.config.privacy.show_project_names = true;
        fs::write(
            &path,
            "enabled = true\n[privacy]\nshow_project_names = false\n",
        )
        .unwrap();
        assert!(state.config.privacy.show_project_names);
        state.set_dual_presence(false);
        let reloaded = AppConfig::load(&path).unwrap();
        assert!(!reloaded.privacy.show_project_names);
        assert!(!reloaded.dual_presence);
        assert!(!state.config.privacy.show_project_names);

        // Invalid TOML on disk must neither be overwritten nor mutate in-memory state.
        fs::write(&path, "[privacy\nbroken =").unwrap();
        state.set_dual_presence(true);
        assert!(state.error.is_some());
        assert!(!state.config.dual_presence);
        assert_eq!(fs::read_to_string(&path).unwrap(), "[privacy\nbroken =");

        // Missing config_path failure leaves selection unchanged so retry stays possible.
        state.config_path = None;
        state.set_dual_presence(true);
        assert!(!state.config.dual_presence);
        assert!(state.error.is_some());

        // Creating a missing config file for the editor must not write defaulted privacy keys.
        let missing_path = dir.join("fresh-config.toml");
        ensure_config_file_without_privacy_defaults(&missing_path).unwrap();
        let starter_text = fs::read_to_string(&missing_path).unwrap();
        assert!(
            !starter_text.contains("show_project_names"),
            "{starter_text}"
        );
        assert!(!starter_text.contains("show_file_names"), "{starter_text}");
        let mut retained = AppConfig::default();
        retained.privacy.show_project_names = false;
        retained.privacy.show_file_names = false;
        let reloaded_retained = retained.reload(&missing_path).unwrap();
        assert!(!reloaded_retained.privacy.show_project_names);
        assert!(!reloaded_retained.privacy.show_file_names);

        // Existing config files must not be overwritten when opening in the editor.
        fs::write(&missing_path, "[privacy]\nshow_project_names = false\n").unwrap();
        ensure_config_file_without_privacy_defaults(&missing_path).unwrap();
        assert_eq!(
            fs::read_to_string(&missing_path).unwrap(),
            "[privacy]\nshow_project_names = false\n"
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
