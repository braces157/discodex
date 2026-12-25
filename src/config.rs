#[cfg(windows)]
use std::os::windows::fs::OpenOptionsExt;
use std::{
    collections::HashSet,
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use winreg::{
    RegKey,
    enums::{HKEY_CURRENT_USER, KEY_SET_VALUE},
};

use crate::{
    appearance::{THEMES, Theme},
    hud_pet,
    provider::Provider,
};

const EMBEDDED_DISCORD_APPLICATION_ID: &str = env!("DISCODEX_EMBEDDED_APPLICATION_ID");
const EMBEDDED_SECONDARY_DISCORD_APPLICATION_ID: &str =
    env!("DISCODEX_EMBEDDED_SECONDARY_APPLICATION_ID");

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AppConfig {
    pub theme: String,
    pub discord_application_id: String,
    pub secondary_discord_application_id: String,
    pub enabled: bool,
    pub start_with_windows: bool,
    pub foreground_detection: bool,
    pub dual_presence: bool,
    pub provider_priority: Vec<String>,
    pub privacy: PrivacySettings,
    pub notifications: NotificationSettings,
    pub hud: HudSettings,
    pub budgets: BudgetSettings,
    pub subscriptions: Vec<SubscriptionPlan>,
    pub animate_window: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct HudSettings {
    pub enabled: bool,
    pub pet: String,
    pub hover_delay_ms: u64,
    pub auto_peek: bool,
    pub sound: bool,
}

impl Default for HudSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            pet: "auto".into(),
            hover_delay_ms: 240,
            auto_peek: true,
            sound: true,
        }
    }
}

impl HudSettings {
    pub fn pet_choice(&self) -> &'static str {
        if self.pet.eq_ignore_ascii_case("auto") {
            "auto"
        } else {
            hud_pet::find(&self.pet).id
        }
    }

    pub fn resolved_pet(&self, theme: &Theme) -> &'static hud_pet::Pet {
        match self.pet_choice() {
            "auto" => theme.companion(),
            id => hud_pet::find(id),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct NotificationSettings {
    pub notify_on_complete: bool,
    pub min_duration_secs: u64,
    pub sound_on_complete: bool,
    pub alert_on_input: bool,
    pub sound_on_input: bool,
}

/// What can ask for the user's attention.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlertKind {
    NeedsInput,
    Finished,
}

/// How loudly an alert shows up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum AlertLevel {
    Quiet,
    Popup,
    Sound,
}

impl Default for NotificationSettings {
    fn default() -> Self {
        Self {
            notify_on_complete: true,
            min_duration_secs: 30,
            sound_on_complete: true,
            alert_on_input: true,
            sound_on_input: true,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct BudgetSettings {
    pub daily_usd: Option<f64>,
    pub weekly_usd: Option<f64>,
    pub monthly_usd: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SubscriptionPlan {
    pub name: String,
    pub provider: String,
    pub monthly_usd: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct PrivacySettings {
    pub share_reasoning: bool,
    pub show_project_names: bool,
    pub show_file_names: bool,
}

impl Default for PrivacySettings {
    fn default() -> Self {
        Self {
            share_reasoning: false,
            show_project_names: true,
            show_file_names: true,
        }
    }
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            theme: THEMES[0].name.into(),
            discord_application_id: String::new(),
            secondary_discord_application_id: String::new(),
            enabled: true,
            start_with_windows: false,
            foreground_detection: true,
            dual_presence: true,
            provider_priority: Vec::new(),
            privacy: PrivacySettings::default(),
            notifications: NotificationSettings::default(),
            hud: HudSettings::default(),
            budgets: BudgetSettings::default(),
            subscriptions: Vec::new(),
            animate_window: true,
        }
    }
}

impl AppConfig {
    pub fn theme(&self) -> &'static Theme {
        Theme::find(&self.theme)
    }

    fn popup_alerts(&self) -> bool {
        self.hud.enabled && self.hud.auto_peek
    }

    /// The alert level that actually applies once the top bar and sound switches count.
    pub fn alert_level(&self, kind: AlertKind) -> AlertLevel {
        let settings = &self.notifications;
        let (shown, sound) = match kind {
            // Finished runs fall back to a Windows notification without the top bar.
            AlertKind::Finished => (settings.notify_on_complete, settings.sound_on_complete),
            AlertKind::NeedsInput => (
                settings.alert_on_input && self.popup_alerts(),
                settings.sound_on_input,
            ),
        };
        match (shown, sound && self.hud.sound && self.popup_alerts()) {
            (false, _) => AlertLevel::Quiet,
            (true, false) => AlertLevel::Popup,
            (true, true) => AlertLevel::Sound,
        }
    }

    /// Like [`Self::alert_level`], but finished runs shorter than the minimum stay quiet.
    pub fn alert_level_for(&self, kind: AlertKind, duration_ms: u64) -> AlertLevel {
        let too_short = kind == AlertKind::Finished
            && duration_ms < self.notifications.min_duration_secs.saturating_mul(1_000);
        if too_short {
            AlertLevel::Quiet
        } else {
            self.alert_level(kind)
        }
    }

    pub fn set_theme_file(&self, path: &Path, theme: &Theme) -> Result<Self, String> {
        // Keep the color and pet choice in the same write, honoring an explicit opt-out.
        match Self::patch_file(path, self, |table, current| {
            table.insert("theme".into(), toml::Value::String(theme.name.into()));
            if current.hud.pet_choice() != "off" {
                let hud = table
                    .entry("hud")
                    .or_insert_with(|| toml::Value::Table(toml::Table::new()));
                hud.as_table_mut()?
                    .insert("pet".into(), toml::Value::String("auto".into()));
            }
            Some(())
        })? {
            PatchOutcome::Updated(config) | PatchOutcome::Unchanged(config) => Ok(config),
        }
    }

    pub fn path() -> io::Result<PathBuf> {
        std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .map(|dir| dir.join("Discodex").join("config.toml"))
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "APPDATA is unavailable"))
    }

    pub fn load_or_create() -> Result<(Self, PathBuf), Box<dyn std::error::Error>> {
        let path = Self::path()?;
        if path.exists() {
            return Ok((Self::load(&path)?, path));
        }

        let config = Self::default();
        config.save(&path)?;
        Ok((config, path))
    }

    pub fn load(path: &std::path::Path) -> Result<Self, Box<dyn std::error::Error>> {
        let text = fs::read_to_string(path)?;
        Ok(toml::from_str(&text)?)
    }

    pub fn reload(&self, path: &std::path::Path) -> Result<Self, Box<dyn std::error::Error>> {
        self.with_updates(&fs::read_to_string(path)?)
    }

    fn with_updates(&self, text: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let updates: toml::Table = toml::from_str(text)?;
        let mut merged = toml::Table::try_from(self)?;
        for (key, value) in updates {
            if matches!(key.as_str(), "privacy" | "notifications" | "hud")
                && let Some(updates) = value.as_table()
                && let Some(existing) = merged.get_mut(&key).and_then(toml::Value::as_table_mut)
            {
                existing.extend(updates.clone());
            } else {
                merged.insert(key, value);
            }
        }
        Ok(merged.try_into()?)
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let text = toml::to_string_pretty(self)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        fs::write(path, text)
    }

    /// Exclusively opens `path` across the full read-modify-write cycle,
    /// parses the current TOML table without synthesizing omitted keys,
    /// runs `mutate` against the freshly loaded config, and writes back only
    /// when `mutate` returns `Some(())`. When `path` does not exist and
    /// `mutate` is a no-op, no file is created or removed.
    pub fn patch_file(
        path: &Path,
        fallback: &Self,
        mut mutate: impl FnMut(&mut toml::Table, &Self) -> Option<()>,
    ) -> Result<PatchOutcome, String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|err| format!("Could not create config directory: {err}"))?;
        }

        for _ in 0..2 {
            match open_exclusive(path, false) {
                Ok(mut file) => {
                    let mut raw = String::new();
                    file.read_to_string(&mut raw)
                        .map_err(|err| format!("Could not read config.toml: {err}"))?;
                    let (mut table, current) = if raw.trim().is_empty() {
                        (toml::Table::new(), fallback.clone())
                    } else {
                        let table = toml::from_str::<toml::Table>(&raw).map_err(|err| {
                            format!(
                                "Could not parse config.toml; fix syntax before editing settings: {err}"
                            )
                        })?;
                        let current = fallback.with_updates(&raw).map_err(|err| {
                            format!(
                                "Could not load config.toml; fix invalid values before editing settings: {err}"
                            )
                        })?;
                        (table, current)
                    };

                    if mutate(&mut table, &current).is_none() {
                        return Ok(PatchOutcome::Unchanged(current));
                    }

                    let serialized = toml::to_string_pretty(&table)
                        .map_err(|err| format!("Could not serialize config.toml: {err}"))?;
                    let candidate = fallback
                        .with_updates(&serialized)
                        .map_err(|err| format!("Invalid config.toml after update: {err}"))?;
                    file.seek(SeekFrom::Start(0))
                        .and_then(|_| file.write_all(serialized.as_bytes()))
                        .and_then(|_| file.set_len(serialized.len() as u64))
                        .and_then(|_| file.flush())
                        .map_err(|err| format!("Could not save config.toml: {err}"))?;
                    return Ok(PatchOutcome::Updated(candidate));
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    let mut table = toml::Table::new();
                    if mutate(&mut table, fallback).is_none() {
                        return Ok(PatchOutcome::Unchanged(fallback.clone()));
                    }

                    let serialized = toml::to_string_pretty(&table)
                        .map_err(|err| format!("Could not serialize config.toml: {err}"))?;
                    let candidate = fallback
                        .with_updates(&serialized)
                        .map_err(|err| format!("Invalid config.toml after update: {err}"))?;

                    match open_exclusive(path, true) {
                        Ok(mut file) => {
                            file.write_all(serialized.as_bytes())
                                .and_then(|_| file.flush())
                                .map_err(|err| format!("Could not save config.toml: {err}"))?;
                            return Ok(PatchOutcome::Updated(candidate));
                        }
                        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                        Err(err) => {
                            return Err(format!("Could not create config.toml exclusively: {err}"));
                        }
                    }
                }
                Err(err) => {
                    return Err(format!("Could not open config.toml exclusively: {err}"));
                }
            }
        }

        Err("Could not open config.toml exclusively after concurrent creation.".into())
    }

    /// Toggles `dual_presence` against the current on-disk `config.toml` while
    /// preserving external edits, omitted `[privacy]` keys, and retained opt-outs.
    pub fn toggle_dual_presence_file(&self, path: &Path) -> Result<Self, String> {
        match Self::patch_file(path, self, |table, current| {
            let next = !current.dual_presence;
            table.insert("dual_presence".into(), toml::Value::Boolean(next));
            Some(())
        })? {
            PatchOutcome::Updated(config) | PatchOutcome::Unchanged(config) => Ok(config),
        }
    }

    /// Toggles `hud.enabled` against the current on-disk `config.toml` while
    /// preserving external edits, omitted `[privacy]` keys, and retained opt-outs.
    pub fn toggle_hud_enabled_file(&self, path: &Path) -> Result<Self, String> {
        self.patch_hud(path, "enabled", |hud| toml::Value::Boolean(!hud.enabled))
    }

    pub fn set_hud_pet_file(&self, path: &Path, pet: &str) -> Result<Self, String> {
        self.patch_hud(path, "pet", |_| toml::Value::String(pet.to_owned()))
    }

    fn patch_hud(
        &self,
        path: &Path,
        key: &str,
        value: impl Fn(&HudSettings) -> toml::Value,
    ) -> Result<Self, String> {
        match Self::patch_file(path, self, |table, current| {
            let hud = table
                .entry("hud")
                .or_insert_with(|| toml::Value::Table(toml::Table::new()));
            hud.as_table_mut()?.insert(key.into(), value(&current.hud));
            Some(())
        })? {
            PatchOutcome::Updated(config) | PatchOutcome::Unchanged(config) => Ok(config),
        }
    }

    pub fn effective_discord_application_id(&self) -> String {
        effective_application_id(
            &self.discord_application_id,
            EMBEDDED_DISCORD_APPLICATION_ID,
        )
    }

    pub fn effective_secondary_discord_application_id(&self) -> Option<String> {
        let primary = self.effective_discord_application_id();
        effective_secondary_application_id(
            &self.secondary_discord_application_id,
            EMBEDDED_SECONDARY_DISCORD_APPLICATION_ID,
            &primary,
        )
    }

    pub fn effective_discord_application_ids(&self) -> Vec<String> {
        let primary = self.effective_discord_application_id();
        if primary.is_empty() {
            return Vec::new();
        }
        let mut ids = vec![primary];
        if self.dual_presence
            && let Some(secondary) = self.effective_secondary_discord_application_id()
        {
            ids.push(secondary);
        }
        ids
    }

    pub fn priority_providers(&self) -> Vec<Provider> {
        let mut seen = HashSet::new();
        let mut ordered = Vec::new();
        for key in &self.provider_priority {
            if let Some(provider) = Provider::from_config_key(key)
                && seen.insert(provider)
            {
                ordered.push(provider);
            }
        }
        ordered
    }

    #[cfg(test)]
    pub fn set_priority_providers(&mut self, providers: &[Provider]) {
        let mut seen = HashSet::new();
        self.provider_priority = providers
            .iter()
            .copied()
            .filter(|provider| seen.insert(*provider))
            .map(|provider| provider.logo_slug().to_string())
            .collect();
    }
}

pub enum PatchOutcome {
    Updated(AppConfig),
    Unchanged(AppConfig),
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

fn effective_application_id(configured: &str, embedded: &str) -> String {
    let configured = configured.trim();
    if !configured.is_empty() {
        configured.to_string()
    } else {
        embedded.trim().to_string()
    }
}

fn effective_secondary_application_id(
    configured: &str,
    embedded: &str,
    primary: &str,
) -> Option<String> {
    let candidate = effective_application_id(configured, embedded);
    (!candidate.is_empty() && candidate != primary.trim()).then_some(candidate)
}

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

pub fn startup_matches_current_exe() -> bool {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let Ok(command) = hkcu
        .open_subkey(RUN_KEY)
        .and_then(|key| key.get_value::<String, _>("Discodex"))
    else {
        return false;
    };
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    if !command.eq_ignore_ascii_case(&format!("\"{}\"", exe.display())) {
        return false;
    }
    // Respect the separate Startup Apps switch in Windows Settings.
    match hkcu
        .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run")
        .and_then(|key| key.get_raw_value("Discodex"))
    {
        Ok(value) => matches!(value.bytes.first(), Some(2 | 6)),
        Err(error) => error.kind() == io::ErrorKind::NotFound,
    }
}

pub fn set_start_with_windows(enabled: bool) -> io::Result<()> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);

    if enabled {
        let executable = std::env::current_exe()?;
        let command = format!("\"{}\"", executable.display());
        let (run_key, _) = hkcu.create_subkey_with_flags(RUN_KEY, KEY_SET_VALUE)?;
        run_key.set_value("Discodex", &command)?;
    } else {
        // A normal launch with startup disabled needs no registry write access
        // unless a previous Discodex startup entry actually needs removing.
        let read_key = match hkcu.open_subkey(RUN_KEY) {
            Ok(key) => key,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        match read_key.get_raw_value("Discodex") {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        }
        let run_key = hkcu.open_subkey_with_flags(RUN_KEY, KEY_SET_VALUE)?;
        match run_key.delete_value("Discodex") {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_fields_use_defaults() {
        let config: AppConfig = toml::from_str("discord_application_id = '123'").unwrap();
        assert_eq!(config.discord_application_id, "123");
        assert!(config.enabled);
        assert!(!config.start_with_windows);
        assert!(config.foreground_detection);
        assert!(!config.privacy.share_reasoning);
        assert!(config.privacy.show_project_names);
        assert!(config.privacy.show_file_names);
        assert!(config.hud.enabled);
        assert_eq!(config.hud.pet_choice(), "auto");
        assert_eq!(config.hud.resolved_pet(config.theme()).id, "sunny");
        assert_eq!(config.hud.hover_delay_ms, 240);
        assert!(config.hud.auto_peek);
        assert!(config.hud.sound);
    }

    #[test]
    fn hud_settings_round_trip_and_partial_reload_preserves_values() {
        let config: AppConfig = toml::from_str("[hud]\nhover_delay_ms = 600").unwrap();
        assert!(config.hud.enabled);
        assert_eq!(config.hud.hover_delay_ms, 600);
        assert!(config.hud.auto_peek);
        assert!(config.hud.sound);

        let updated = config
            .with_updates("[hud]\nauto_peek = false\nsound = false")
            .unwrap();
        assert!(updated.hud.enabled);
        assert_eq!(updated.hud.hover_delay_ms, 600);
        assert!(!updated.hud.auto_peek);
        assert!(!updated.hud.sound);
    }

    #[test]
    fn theme_selection_pairs_pets_preserves_off_and_allows_manual_overrides() {
        let path = std::env::temp_dir().join(format!("discodex-theme-{}.toml", std::process::id()));
        fs::write(
            &path,
            "[hud]\npet = 'mochi'\nsound = false\n[privacy]\nshow_file_names = false\n",
        )
        .unwrap();
        let config = AppConfig::default();
        let saved = config.set_theme_file(&path, Theme::find("mint")).unwrap();
        assert_eq!(saved.hud.resolved_pet(saved.theme()).id, "basil");
        assert!(!saved.hud.sound);
        assert!(!saved.privacy.show_file_names);
        let pinned = config.set_hud_pet_file(&path, "yuki").unwrap();
        assert_eq!(pinned.theme().name, "Mint");
        assert_eq!(pinned.hud.resolved_pet(pinned.theme()).id, "yuki");
        config.set_hud_pet_file(&path, "off").unwrap();
        config.set_theme_file(&path, Theme::find("lilac")).unwrap();
        let disabled = AppConfig::load(&path).unwrap();
        assert_eq!(disabled.hud.resolved_pet(disabled.theme()).id, "off");
        let restored = config.set_hud_pet_file(&path, "auto").unwrap();
        assert_eq!(restored.hud.resolved_pet(restored.theme()).id, "boo");
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn toggle_hud_enabled_file_preserves_external_edits_and_privacy() {
        let dir =
            std::env::temp_dir().join(format!("discodex-hud-toggle-test-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("config.toml");
        fs::write(
            &path,
            "[privacy]\nshow_project_names = false\n[hud]\nhover_delay_ms = 500\n",
        )
        .unwrap();

        let fallback = AppConfig::default();
        let toggled = fallback.toggle_hud_enabled_file(&path).unwrap();
        assert!(!toggled.hud.enabled);
        assert_eq!(toggled.hud.hover_delay_ms, 500);
        assert!(!toggled.privacy.show_project_names);

        let selected = fallback.set_hud_pet_file(&path, "mochi").unwrap();
        assert_eq!(selected.hud.pet, "mochi");
        assert!(!selected.hud.enabled);
        assert_eq!(AppConfig::load(&path).unwrap().hud.pet, "mochi");

        let disk = fs::read_to_string(&path).unwrap();
        assert!(disk.contains("show_project_names = false"));
        assert!(disk.contains("hover_delay_ms = 500"));
        assert!(disk.contains("enabled = false"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn privacy_options_round_trip_and_partial_tables_keep_safe_defaults() {
        let config: AppConfig = toml::from_str("[privacy]\nshow_file_names = false").unwrap();
        assert!(!config.privacy.share_reasoning);
        assert!(!config.privacy.show_file_names);
        assert!(config.privacy.show_project_names);
        let encoded = toml::to_string(&config).unwrap();
        assert_eq!(toml::from_str::<AppConfig>(&encoded).unwrap(), config);
    }

    #[test]
    fn partial_config_reloads_never_reset_existing_privacy_settings() {
        let config = AppConfig {
            enabled: false,
            privacy: PrivacySettings {
                share_reasoning: false,
                show_project_names: false,
                show_file_names: false,
            },
            ..AppConfig::default()
        };
        for text in [
            "",
            "[privacy]",
            "enabled = false",
            "[privacy]\nshare_reasoning = false",
        ] {
            assert_eq!(config.with_updates(text).unwrap(), config);
        }
        assert!(
            config
                .with_updates("[privacy]\nshow_project_names =")
                .is_err()
        );
        let updated = config
            .with_updates("[privacy]\nshow_file_names = true")
            .unwrap();
        assert!(updated.privacy.show_file_names);
        assert!(!updated.privacy.show_project_names);
        assert!(!updated.enabled);
    }

    #[test]
    fn config_id_overrides_embedded_id() {
        assert_eq!(effective_application_id("222", "111"), "222");
        assert_eq!(effective_application_id("", "111"), "111");
        assert_eq!(effective_application_id("   ", "111"), "111");
    }

    #[test]
    fn secondary_id_requires_distinct_non_empty_value_and_respects_dual_toggle() {
        assert_eq!(
            effective_secondary_application_id("222", "", "111"),
            Some("222".to_string())
        );
        assert_eq!(effective_secondary_application_id("111", "", "111"), None);
        assert_eq!(effective_secondary_application_id("", "111", "111"), None);
        assert_eq!(
            effective_secondary_application_id("", "333", "111"),
            Some("333".to_string())
        );

        let mut config = AppConfig {
            discord_application_id: "111".to_string(),
            secondary_discord_application_id: "222".to_string(),
            dual_presence: true,
            ..AppConfig::default()
        };
        assert_eq!(
            config.effective_discord_application_ids(),
            vec!["111", "222"]
        );

        config.dual_presence = false;
        assert_eq!(config.effective_discord_application_ids(), vec!["111"]);

        config.dual_presence = true;
        config.secondary_discord_application_id = "111".to_string();
        assert_eq!(config.effective_discord_application_ids(), vec!["111"]);
    }

    #[test]
    fn provider_priority_deduplicates_accepts_names_and_round_trips() {
        let mut config: AppConfig = toml::from_str(
            r#"
            dual_presence = true
            provider_priority = ["Claude Code", "codex", "claude-code", "invalid", "t3-code"]
            "#,
        )
        .unwrap();
        assert_eq!(
            config.priority_providers(),
            vec![Provider::ClaudeCode, Provider::Codex, Provider::T3Code]
        );
        config.set_priority_providers(&[Provider::T3Code, Provider::Codex, Provider::T3Code]);
        assert_eq!(config.provider_priority, vec!["t3-code", "codex"]);
    }

    #[test]
    fn patch_file_noop_does_not_create_file_and_tray_dual_toggle_preserves_external_privacy_edits()
    {
        let dir =
            std::env::temp_dir().join(format!("discodex-config-patch-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");

        // Missing-file no-op must never create a temporary file on disk.
        let outcome = AppConfig::patch_file(&path, &AppConfig::default(), |_, _| None)
            .expect("no-op patch succeeds");
        assert!(matches!(outcome, PatchOutcome::Unchanged(_)));
        assert!(!path.exists());

        // Tray dual-presence toggle against an externally updated privacy config
        // preserves the external privacy opt-out and toggles against disk state.
        fs::write(
            &path,
            "dual_presence = true\n[privacy]\nshow_project_names = false\n",
        )
        .unwrap();
        let stale_worker_config = AppConfig {
            dual_presence: true,
            privacy: PrivacySettings {
                share_reasoning: false,
                show_project_names: true,
                show_file_names: true,
            },
            ..AppConfig::default()
        };
        let updated = stale_worker_config
            .toggle_dual_presence_file(&path)
            .expect("toggle succeeds");
        assert!(!updated.dual_presence);
        assert!(!updated.privacy.show_project_names);
        let raw = fs::read_to_string(&path).unwrap();
        assert!(!raw.contains("show_file_names"), "{raw}");
        let reloaded = AppConfig::load(&path).unwrap();
        assert!(!reloaded.dual_presence);
        assert!(!reloaded.privacy.show_project_names);

        // Corrupt TOML on disk is rejected without overwriting.
        fs::write(&path, "[privacy\nbroken =").unwrap();
        assert!(updated.toggle_dual_presence_file(&path).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "[privacy\nbroken =");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn phase2_notifications_budgets_and_subscriptions_round_trip_and_reload() {
        let base: AppConfig = toml::from_str(
            r#"
            [notifications]
            notify_on_complete = false
            min_duration_secs = 45

            [budgets]
            daily_usd = 25.0
            monthly_usd = 500.0

            [[subscriptions]]
            name = "Claude Max"
            provider = "claude-code"
            monthly_usd = 200.0
            "#,
        )
        .unwrap();
        assert!(!base.notifications.notify_on_complete);
        assert_eq!(base.notifications.min_duration_secs, 45);
        assert_eq!(base.budgets.daily_usd, Some(25.0));
        assert_eq!(base.budgets.weekly_usd, None);
        assert_eq!(base.budgets.monthly_usd, Some(500.0));
        assert_eq!(base.subscriptions.len(), 1);
        assert_eq!(base.subscriptions[0].name, "Claude Max");

        // Partial notification reload preserves unspecified fields.
        let toggled = base
            .with_updates("[notifications]\nnotify_on_complete = true\n")
            .unwrap();
        assert!(toggled.notifications.notify_on_complete);
        assert_eq!(toggled.notifications.min_duration_secs, 45);

        // Clearing a budget cap inside [budgets] removes the cleared cap on reload.
        let cleared = base
            .with_updates("subscriptions = []\n[budgets]\nmonthly_usd = 500.0\n")
            .unwrap();
        assert_eq!(cleared.budgets.daily_usd, None);
        assert_eq!(cleared.budgets.monthly_usd, Some(500.0));
        assert!(cleared.subscriptions.is_empty());
    }
}
