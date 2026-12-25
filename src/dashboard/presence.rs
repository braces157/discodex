//! Settings the window can change. Every edit patches `config.toml`, which the tray watches.
#[cfg(windows)]
use std::os::windows::fs::OpenOptionsExt;
use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};

use crate::{
    appearance::Theme,
    config::{AlertKind, AlertLevel, AppConfig, PatchOutcome, SubscriptionPlan},
    provider::Provider,
    usage::UsagePeriod,
};

#[derive(Debug, Clone)]
pub struct PresenceSettingsState {
    pub config_path: Option<PathBuf>,
    pub config: AppConfig,
    pub error: Option<String>,
    config_mtime: Option<SystemTime>,
}

/// The table at `name`, created when missing.
fn section<'a>(table: &'a mut toml::Table, name: &str) -> Option<&'a mut toml::Table> {
    let entry = table
        .entry(name.to_owned())
        .or_insert_with(|| toml::Value::Table(toml::Table::new()));
    if !entry.is_table() {
        *entry = toml::Value::Table(toml::Table::new());
    }
    entry.as_table_mut()
}

fn slug_array(order: &[Provider]) -> toml::Value {
    let slugs = order.iter().map(|provider| provider.logo_slug().to_owned());
    toml::Value::Array(slugs.map(toml::Value::String).collect())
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
                            Some(format!("Can't read the settings file. {err}")),
                        ),
                    }
                } else {
                    (AppConfig::default(), None)
                };
                Self {
                    config_path: Some(path),
                    config,
                    error,
                    config_mtime: mtime,
                }
            }
            Err(err) => Self {
                config_path: None,
                config: AppConfig::default(),
                error: Some(format!("Can't find the settings file. {err}")),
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
                self.error = Some(format!("Can't read the settings file. {err}"));
            }
        }
    }

    /// Writes one switch, such as `set("hud", "sound", false)`. Top-level keys have no section.
    pub fn set(&mut self, name: &str, key: &str, value: impl Into<toml::Value>) {
        let value = value.into();
        self.patch(|table, _| {
            let table = if name.is_empty() {
                table
            } else {
                section(table, name)?
            };
            table.insert(key.to_owned(), value.clone());
            Some(())
        });
    }

    fn set_priority(&mut self, change: impl Fn(&mut Vec<Provider>)) {
        self.patch(|table, current| {
            let before = current.priority_providers();
            let mut order = before.clone();
            change(&mut order);
            (order != before).then(|| {
                table.insert("provider_priority".into(), slug_array(&order));
            })
        });
    }

    /// Puts `provider` ahead of every other agent on Discord.
    pub fn put_first(&mut self, provider: Provider) {
        self.set_priority(|order| {
            order.retain(|other| *other != provider);
            order.insert(0, provider);
        });
    }

    pub fn remove_priority(&mut self, provider: Provider) {
        self.set_priority(|order| order.retain(|other| *other != provider));
    }

    pub fn clear_priority(&mut self) {
        self.set_priority(Vec::clear);
    }

    pub fn set_theme(&mut self, theme: &Theme) {
        let Some(path) = self.config_path.clone() else {
            self.error = Some("Can't save. The settings file is missing.".into());
            return;
        };
        match self.config.set_theme_file(&path, theme) {
            Ok(config) => {
                self.config = config;
                self.config_mtime = file_mtime(&path);
                self.error = None;
            }
            Err(error) => self.error = Some(error),
        }
    }

    /// Changes how loud one kind of alert is and leaves the other kind as it was.
    pub fn set_alert(&mut self, kind: AlertKind, level: AlertLevel) {
        self.patch(|table, current| {
            let pick = |of: AlertKind| {
                if of == kind {
                    level
                } else {
                    current.alert_level(of)
                }
            };
            let input = pick(AlertKind::NeedsInput);
            let finished = pick(AlertKind::Finished);
            let sound = [input, finished].contains(&AlertLevel::Sound);
            let alerts = section(table, "notifications")?;
            for (key, on) in [
                ("alert_on_input", input > AlertLevel::Quiet),
                ("sound_on_input", input == AlertLevel::Sound),
                ("notify_on_complete", finished > AlertLevel::Quiet),
                ("sound_on_complete", finished == AlertLevel::Sound),
            ] {
                alerts.insert(key.into(), on.into());
            }
            // The top bar carries these alerts, so it has to be on.
            if sound || input > AlertLevel::Quiet {
                let hud = section(table, "hud")?;
                hud.insert("enabled".into(), true.into());
                hud.insert("auto_peek".into(), true.into());
                if sound {
                    hud.insert("sound".into(), true.into());
                }
            }
            Some(())
        });
    }

    /// Name and saved limit of the budget for `period`. All time has none.
    pub fn budget(&self, period: UsagePeriod) -> Option<(&'static str, Option<f64>)> {
        let budgets = &self.config.budgets;
        match period {
            UsagePeriod::Last24h => Some(("Daily budget", budgets.daily_usd)),
            UsagePeriod::Week => Some(("Weekly budget", budgets.weekly_usd)),
            UsagePeriod::Month => Some(("Monthly budget", budgets.monthly_usd)),
            UsagePeriod::All => None,
        }
    }

    pub fn set_budget(&mut self, period: UsagePeriod, usd: Option<f64>) {
        let key = match period {
            UsagePeriod::Last24h => "daily_usd",
            UsagePeriod::Week => "weekly_usd",
            UsagePeriod::Month => "monthly_usd",
            UsagePeriod::All => return,
        };
        let usd = usd.filter(|usd| usd.is_finite() && *usd > 0.0);
        if self.budget(period).is_some_and(|(_, saved)| saved == usd) {
            return;
        }
        self.patch(|table, _| {
            let budgets = section(table, "budgets")?;
            match usd {
                Some(usd) => {
                    budgets.insert(key.into(), usd.into());
                }
                None => {
                    budgets.remove(key);
                }
            }
            Some(())
        });
    }

    pub fn add_subscription(&mut self, plan: SubscriptionPlan) {
        self.patch(|table, current| {
            let same = |other: &SubscriptionPlan| {
                other.provider == plan.provider
                    && (other.monthly_usd - plan.monthly_usd).abs() < 0.01
            };
            if !plan.monthly_usd.is_finite()
                || plan.monthly_usd <= 0.0
                || current.subscriptions.iter().any(same)
            {
                return None;
            }
            let mut plans = current.subscriptions.clone();
            plans.push(plan.clone());
            table.insert("subscriptions".into(), toml::Value::try_from(&plans).ok()?);
            Some(())
        });
    }

    pub fn remove_subscription(&mut self, plan: &SubscriptionPlan) {
        self.patch(|table, current| {
            let mut plans = current.subscriptions.clone();
            plans.remove(plans.iter().position(|other| other == plan)?);
            table.insert("subscriptions".into(), toml::Value::try_from(&plans).ok()?);
            Some(())
        });
    }

    pub fn open_config(&mut self) {
        let Some(path) = &self.config_path else {
            self.error = Some("Can't find the settings folder.".into());
            return;
        };
        let opened = ensure_config_file_without_privacy_defaults(path).and_then(|()| {
            std::process::Command::new("notepad.exe")
                .arg(path)
                .spawn()
                .map(|_| ())
        });
        if let Err(error) = opened {
            self.error = Some(format!("Couldn't open the settings file. {error}"));
        }
    }

    /// Exclusively patches `config.toml` against fresh on-disk state without
    /// synthesizing omitted privacy keys, and updates `self.config` only after
    /// persistence succeeds.
    fn patch(&mut self, mutate: impl FnMut(&mut toml::Table, &AppConfig) -> Option<()>) {
        let Some(path) = self.config_path.clone() else {
            self.error = Some("Can't save. The settings file is missing.".into());
            return;
        };
        match AppConfig::patch_file(&path, &AppConfig::default(), mutate) {
            Ok(PatchOutcome::Updated(config) | PatchOutcome::Unchanged(config)) => {
                self.config = config;
                self.config_mtime = file_mtime(&path);
                self.error = None;
            }
            Err(error) => self.error = Some(error),
        }
    }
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
            error: None,
            config_mtime: None,
        };
        (state, dir)
    }

    #[test]
    fn priority_mutations_persist_order_and_dual_toggle_to_config() {
        let (mut state, dir) = temp_state("mutations");
        state.put_first(Provider::ClaudeCode);
        state.put_first(Provider::T3Code);
        state.put_first(Provider::ClaudeCode);
        state.put_first(Provider::T3Code);
        state.put_first(Provider::Codex);
        assert_eq!(
            state.config.priority_providers(),
            vec![Provider::Codex, Provider::T3Code, Provider::ClaudeCode]
        );
        state.remove_priority(Provider::Codex);
        assert_eq!(
            state.config.priority_providers(),
            vec![Provider::T3Code, Provider::ClaudeCode]
        );
        state.set("", "dual_presence", false);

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
        state.put_first(Provider::ZCode);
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
        state.put_first(Provider::ZCode);
        let reloaded = AppConfig::load(&path).unwrap();
        assert_eq!(
            reloaded.priority_providers(),
            vec![Provider::ZCode, Provider::ClaudeCode, Provider::Codex]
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
            state.set("", "dual_presence", false);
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
        state.set("", "dual_presence", false);
        let reloaded = AppConfig::load(&path).unwrap();
        assert!(!reloaded.privacy.show_project_names);
        assert!(!reloaded.dual_presence);
        assert!(!state.config.privacy.show_project_names);

        // Invalid TOML on disk must neither be overwritten nor mutate in-memory state.
        fs::write(&path, "[privacy\nbroken =").unwrap();
        state.set("", "dual_presence", true);
        assert!(state.error.is_some());
        assert!(!state.config.dual_presence);
        assert_eq!(fs::read_to_string(&path).unwrap(), "[privacy\nbroken =");

        // Missing config_path failure leaves selection unchanged so retry stays possible.
        state.config_path = None;
        state.set("", "dual_presence", true);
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

    #[test]
    fn changing_one_alert_never_changes_the_other() {
        let (mut state, dir) = temp_state("alerts");
        let level = |state: &PresenceSettingsState, kind| state.config.alert_level(kind);
        let (input, finished) = (AlertKind::NeedsInput, AlertKind::Finished);

        state.set_alert(finished, AlertLevel::Quiet);
        assert_eq!(level(&state, input), AlertLevel::Sound);
        assert_eq!(level(&state, finished), AlertLevel::Quiet);

        // Sound was switched off for everything, then wanted for finished runs only.
        state.set("hud", "sound", false);
        assert_eq!(level(&state, input), AlertLevel::Popup);
        state.set_alert(finished, AlertLevel::Sound);
        assert_eq!(level(&state, input), AlertLevel::Popup);
        assert_eq!(level(&state, finished), AlertLevel::Sound);

        // Without the top bar nothing can pop up, so asking for it turns the bar back on.
        state.set("hud", "enabled", false);
        assert_eq!(level(&state, input), AlertLevel::Quiet);
        assert_eq!(level(&state, finished), AlertLevel::Popup);
        state.set_alert(input, AlertLevel::Popup);
        assert!(state.config.hud.enabled);
        assert_eq!(level(&state, input), AlertLevel::Popup);
        assert_eq!(level(&state, finished), AlertLevel::Popup);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn budgets_save_per_period_and_clear_when_emptied() {
        let (mut state, dir) = temp_state("budgets");
        state.set_budget(UsagePeriod::Week, Some(1_200.0));
        state.set_budget(UsagePeriod::Month, Some(4_500.0));
        assert_eq!(state.budget(UsagePeriod::Week).unwrap().1, Some(1_200.0));
        state.set_budget(UsagePeriod::Week, None);
        let saved = AppConfig::load(state.config_path.as_ref().unwrap()).unwrap();
        assert_eq!(saved.budgets.weekly_usd, None);
        assert_eq!(saved.budgets.monthly_usd, Some(4_500.0));
        assert_eq!(state.budget(UsagePeriod::All), None);
        let _ = fs::remove_dir_all(&dir);
    }
}
