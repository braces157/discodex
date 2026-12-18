use discord_rich_presence::{DiscordIpc, DiscordIpcClient, activity};

use crate::{config::PrivacySettings, events::StepSummary, provider::Provider, state::Phase};

const DISCODEX_LOGO_URL: &str =
    "https://raw.githubusercontent.com/braces157/discodex/main/assets/brand/discodex-512.png?v=2";
const MIN_ACTIVITY_UPDATE_MS: i64 = 5_000;
const HEALTHCHECK_MIN_AGE_MS: i64 = 15_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresenceSnapshot {
    pub provider: Provider,
    pub project: String,
    pub project_stack: Option<String>,
    pub current_file: Option<String>,
    pub current_language: Option<String>,
    pub activity: String,
    pub phase: Phase,
    pub started_at_ms: i64,
    pub agent: Option<String>,
    pub reasoning: Option<String>,
    pub step_summary: Option<StepSummary>,
}

impl PresenceSnapshot {
    pub fn redacted(&self, privacy: &PrivacySettings) -> Self {
        let mut snapshot = self.clone();
        if !privacy.show_project_names {
            snapshot.project = snapshot.provider.display_name().to_string();
            snapshot.activity = crate::live_agents::redact_activity_for_privacy(
                &snapshot.activity,
                privacy.show_project_names,
            );
        }
        if !privacy.show_file_names {
            snapshot.current_file = None;
        }
        if !privacy.share_reasoning || !privacy.show_project_names || !privacy.show_file_names {
            snapshot.reasoning = None;
            if let Some(steps) = snapshot.step_summary.as_mut() {
                steps.current = None;
            }
            if snapshot.activity.starts_with("Reasoning:") {
                snapshot.activity = "Thinking through changes".to_string();
            }
        }
        snapshot
    }
}

#[derive(Debug, Default)]
struct SlotThrottle {
    last_payload: Option<serde_json::Value>,
    last_sent_at_ms: Option<i64>,
    pending_update: bool,
}

impl SlotThrottle {
    fn should_send(
        &mut self,
        payload: &serde_json::Value,
        now_ms: i64,
        force_refresh: bool,
    ) -> bool {
        if self.last_payload.as_ref() == Some(payload) {
            self.pending_update = false;
            return force_refresh
                && self
                    .last_sent_at_ms
                    .is_none_or(|ts| now_ms.saturating_sub(ts) >= HEALTHCHECK_MIN_AGE_MS);
        }
        if self.last_payload.is_none()
            || self
                .last_sent_at_ms
                .is_none_or(|ts| now_ms.saturating_sub(ts) >= MIN_ACTIVITY_UPDATE_MS)
        {
            true
        } else {
            self.pending_update = true;
            false
        }
    }

    fn mark_sent(&mut self, payload: serde_json::Value, now_ms: i64) {
        self.last_payload = Some(payload);
        self.last_sent_at_ms = Some(now_ms);
        self.pending_update = false;
    }

    fn mark_cleared(&mut self) {
        self.last_payload = None;
        self.pending_update = false;
    }

    fn reset(&mut self) {
        self.last_payload = None;
        self.last_sent_at_ms = None;
        self.pending_update = false;
    }

    fn has_activity(&self) -> bool {
        self.last_payload.is_some()
    }

    fn next_flush_deadline_ms(&self) -> Option<i64> {
        self.pending_update
            .then(|| {
                self.last_sent_at_ms
                    .map(|ts| ts.saturating_add(MIN_ACTIVITY_UPDATE_MS))
            })
            .flatten()
    }
}

struct PresenceSlot {
    application_id: String,
    secondary: bool,
    client: Option<DiscordIpcClient>,
    throttle: SlotThrottle,
    last_error: Option<String>,
}

impl PresenceSlot {
    fn new(application_id: String, secondary: bool) -> Self {
        Self {
            application_id,
            secondary,
            client: None,
            throttle: SlotThrottle::default(),
            last_error: None,
        }
    }

    fn is_connected(&self) -> bool {
        self.client.is_some()
    }

    fn next_flush_deadline_ms(&self) -> Option<i64> {
        self.client
            .is_some()
            .then(|| self.throttle.next_flush_deadline_ms())
            .flatten()
    }

    fn diagnostic_status(&self) -> String {
        if self.application_id.trim().is_empty() {
            "Application ID missing".to_string()
        } else if self.is_connected() {
            "Connected".to_string()
        } else if let Some(error) = &self.last_error {
            format!("Disconnected. Last IPC error: {error}")
        } else {
            "Not connected. No presence has required a connection yet".to_string()
        }
    }

    fn sync(
        &mut self,
        desired: Option<&PresenceSnapshot>,
        now_ms: i64,
        force_refresh: bool,
        allow_reconnect: bool,
        privacy: &PrivacySettings,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let redacted = desired.map(|snapshot| snapshot.redacted(privacy));
        let desired = redacted.as_ref();
        if self.application_id.trim().is_empty() {
            self.disconnect();
            return Ok(());
        }
        if desired.is_none() && self.client.is_none() {
            self.throttle.mark_cleared();
            return Ok(());
        }
        if desired.is_some() && self.client.is_none() {
            if !allow_reconnect {
                return Ok(());
            }
            let mut client = DiscordIpcClient::new(&self.application_id);
            if let Err(error) = client.connect() {
                self.client = None;
                self.last_error = Some(error.to_string());
                return Err(Box::new(error));
            }
            self.client = Some(client);
            self.throttle.reset();
        }

        match desired {
            Some(snapshot) => {
                // Discord Desktop only displays one `Playing` (type 0) RPC card at a time;
                // pairing Slot 1 (`Playing`) with Slot 2 (`Watching`, type 3) on a distinct
                // Application ID lets Discord render both cards simultaneously from one process.
                let activity_type = self.secondary.then_some(activity::ActivityType::Watching);
                let activity = build_activity_with_type(snapshot, privacy, activity_type);
                let payload = serde_json::to_value(&activity).unwrap_or(serde_json::Value::Null);
                if self.throttle.should_send(&payload, now_ms, force_refresh) {
                    if let Err(error) = self.client.as_mut().unwrap().set_activity(activity) {
                        self.last_error = Some(error.to_string());
                        self.disconnect();
                        return Err(Box::new(error));
                    }
                    self.throttle.mark_sent(payload, now_ms);
                    self.last_error = None;
                }
            }
            None if self.throttle.has_activity() => {
                if let Err(error) = self.client.as_mut().unwrap().clear_activity() {
                    self.last_error = Some(error.to_string());
                    self.disconnect();
                    return Err(Box::new(error));
                }
                self.throttle.mark_cleared();
                self.last_error = None;
            }
            None => {
                self.throttle.mark_cleared();
            }
        }
        Ok(())
    }

    fn disconnect(&mut self) {
        if let Some(mut client) = self.client.take() {
            let _ = client.close();
        }
        self.throttle.reset();
    }
}

impl Drop for PresenceSlot {
    fn drop(&mut self) {
        self.disconnect();
    }
}

pub struct DiscordPublisher {
    slots: Vec<PresenceSlot>,
}

impl DiscordPublisher {
    pub fn new(application_ids: Vec<String>) -> Self {
        let mut slots = Vec::new();
        for id in application_ids {
            let trimmed = id.trim();
            if trimmed.is_empty() {
                continue;
            }
            if slots
                .iter()
                .any(|slot: &PresenceSlot| slot.application_id == trimmed)
            {
                continue;
            }
            let secondary = !slots.is_empty();
            slots.push(PresenceSlot::new(trimmed.to_string(), secondary));
        }
        Self { slots }
    }

    pub fn slot_count(&self) -> usize {
        self.slots.len()
    }

    pub fn is_connected(&self) -> bool {
        self.slots.iter().any(PresenceSlot::is_connected)
    }

    pub fn slot_connected(&self, index: usize) -> bool {
        self.slots
            .get(index)
            .is_some_and(PresenceSlot::is_connected)
    }

    pub fn all_needed_connected(&self, needed: usize) -> bool {
        let active = needed.min(self.slots.len());
        active > 0
            && self
                .slots
                .iter()
                .take(active)
                .all(PresenceSlot::is_connected)
    }

    pub fn diagnostic_status(&self, dual_enabled: bool) -> String {
        match self.slots.as_slice() {
            [] => "Application ID missing".to_string(),
            [single] => {
                let status = single.diagnostic_status();
                if dual_enabled {
                    format!(
                        "{status} (1 slot active; set secondary_discord_application_id in config.toml for 2 simultaneous presences)"
                    )
                } else {
                    status
                }
            }
            slots => slots
                .iter()
                .enumerate()
                .map(|(index, slot)| format!("Slot {}: {}", index + 1, slot.diagnostic_status()))
                .collect::<Vec<_>>()
                .join(" | "),
        }
    }

    pub fn next_flush_deadline_ms(&self) -> Option<i64> {
        self.slots
            .iter()
            .filter_map(PresenceSlot::next_flush_deadline_ms)
            .min()
    }

    pub fn has_due_flush(&self, now_ms: i64) -> bool {
        self.next_flush_deadline_ms()
            .is_some_and(|deadline| now_ms >= deadline)
    }

    pub fn sync_many(
        &mut self,
        desired: &[PresenceSnapshot],
        now_ms: i64,
        force_refresh: bool,
        allow_reconnect: bool,
        privacy: &PrivacySettings,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut first_error: Option<Box<dyn std::error::Error>> = None;
        for (index, slot) in self.slots.iter_mut().enumerate() {
            if let Err(error) = slot.sync(
                desired.get(index),
                now_ms,
                force_refresh,
                allow_reconnect,
                privacy,
            ) && first_error.is_none()
            {
                first_error = Some(error);
            }
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    pub fn clear_all(&mut self, privacy: &PrivacySettings) {
        let _ = self.sync_many(&[], 0, false, false, privacy);
    }
}

#[cfg(test)]
pub(crate) fn build_activity(
    snapshot: &PresenceSnapshot,
    privacy: &PrivacySettings,
) -> activity::Activity<'static> {
    build_activity_with_type(snapshot, privacy, None)
}

pub(crate) fn build_activity_with_type(
    snapshot: &PresenceSnapshot,
    privacy: &PrivacySettings,
    activity_type: Option<activity::ActivityType>,
) -> activity::Activity<'static> {
    let snapshot = snapshot.redacted(privacy);
    let context = snapshot
        .current_language
        .as_deref()
        .or(snapshot.project_stack.as_deref());
    let provider = snapshot.provider.display_name();

    let mut details = match (snapshot.project == provider, &snapshot.agent, context) {
        (true, Some(agent), Some(ctx)) => format!("{agent} • {ctx}"),
        (true, Some(agent), None) => agent.clone(),
        (true, None, Some(ctx)) => ctx.to_string(),
        (true, None, None) => snapshot.project.clone(),
        (false, Some(agent), Some(ctx)) => {
            format!("{agent} • {} • {ctx}", snapshot.project)
        }
        (false, Some(agent), None) => {
            format!("{agent} • {}", snapshot.project)
        }
        (false, None, Some(ctx)) => {
            format!("{} • {ctx}", snapshot.project)
        }
        (false, None, None) => snapshot.project.clone(),
    };
    truncate_in_place(&mut details, 128);

    let step_badge = snapshot.step_summary.as_ref().map(StepSummary::count_label);
    let step_current = snapshot
        .step_summary
        .as_ref()
        .and_then(|s| s.current.as_deref())
        .filter(|s| !s.trim().is_empty());

    let mut state = if snapshot.phase == Phase::Thinking {
        let label = step_current
            .or_else(|| {
                snapshot
                    .reasoning
                    .as_deref()
                    .filter(|r| !r.trim().is_empty())
            })
            .unwrap_or(snapshot.activity.as_str());
        let body = match snapshot.current_file.as_deref() {
            Some(file) => format!("{file} • {label}"),
            None => label.to_string(),
        };
        match step_badge {
            Some(badge) => format!("{badge} • {body}"),
            None => body,
        }
    } else {
        let tool_state = match snapshot.current_file.as_deref() {
            Some(file) => format!("{file} • {}", snapshot.activity),
            None => snapshot.activity.clone(),
        };
        let extra = step_current.or_else(|| {
            snapshot
                .reasoning
                .as_deref()
                .filter(|r| !r.trim().is_empty())
        });
        let body = match extra {
            Some(text) => format!("{tool_state} • {text}"),
            None => tool_state,
        };
        match step_badge {
            Some(badge) => format!("{badge} • {body}"),
            None => body,
        }
    };
    truncate_in_place(&mut state, 128);

    let mut activity = if matches!(activity_type, Some(activity::ActivityType::Watching)) {
        let mut combined = if details.is_empty() {
            state
        } else if state.is_empty() {
            details
        } else {
            format!("{details} • {state}")
        };
        truncate_in_place(&mut combined, 128);
        // Discord renders `Watching {name}` on the header and only two body lines (`details`,
        // `state`). A ZWSP name keeps the header reading `Watching`, puts the provider on the
        // bold first line like `Playing`, and `StatusDisplayType::Details` keeps member-list
        // status text reading `Watching {provider}`.
        activity::Activity::new()
            .name("\u{200b}")
            .details(provider)
            .state(combined)
            .status_display_type(activity::StatusDisplayType::Details)
            .timestamps(activity::Timestamps::new().start(snapshot.started_at_ms))
    } else {
        activity::Activity::new()
            .name(provider)
            .details(details)
            .state(state)
            .timestamps(activity::Timestamps::new().start(snapshot.started_at_ms))
    };
    if let Some(kind) = activity_type {
        activity = activity.activity_type(kind);
    }

    let mut large_text = match &snapshot.agent {
        Some(agent) => format!("{provider} • {agent}"),
        None => provider.to_string(),
    };
    truncate_in_place(&mut large_text, 128);
    activity = activity.assets(
        activity::Assets::new()
            .large_image(snapshot.provider.logo_url())
            .large_text(large_text)
            .small_image(DISCODEX_LOGO_URL)
            .small_text("Discodex")
            .small_url(env!("CARGO_PKG_HOMEPAGE")),
    );

    activity
}

fn truncate_in_place(s: &mut String, max_bytes: usize) {
    if s.len() <= max_bytes {
        return;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s.truncate(end);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracted_confidential_heading_requires_opt_in_in_every_payload() {
        use crate::{events::ParsedEvent, state::ActivityState};
        let mut state = ActivityState::default();
        let path = std::path::Path::new("session.jsonl");
        state.apply(
            path,
            Provider::Antigravity,
            ParsedEvent::TaskStarted {
                started_at_ms: 1234,
            },
            1234,
        );
        let line = r#"{"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","thinking":"**confidential-client acquisition**\nPRIVATE_BODY","tool_calls":[]}"#;
        for event in crate::sources::parse_log_line(Provider::Antigravity, line) {
            state.apply(path, Provider::Antigravity, event, 1235);
        }
        let mut snapshot = state.selected_presence().unwrap();
        assert_eq!(
            snapshot.reasoning.as_deref(),
            Some("confidential-client acquisition")
        );
        snapshot.project = "SECRET_PROJECT".to_string();
        snapshot.current_file = Some("SECRET_FILE.rs".to_string());
        for phase in [
            Phase::Thinking,
            Phase::RunningTools,
            Phase::WaitingForInput,
            Phase::Waiting,
        ] {
            snapshot.phase = phase;
            for share_reasoning in [false, true] {
                for show_project_names in [false, true] {
                    for show_file_names in [false, true] {
                        let privacy = PrivacySettings {
                            share_reasoning,
                            show_project_names,
                            show_file_names,
                        };
                        let payload =
                            serde_json::to_value(build_activity(&snapshot, &privacy)).unwrap();
                        let outgoing = payload.to_string();
                        assert_eq!(
                            outgoing.contains("confidential-client acquisition"),
                            share_reasoning && show_project_names && show_file_names
                        );
                        assert_eq!(outgoing.contains("SECRET_PROJECT"), show_project_names);
                        assert_eq!(outgoing.contains("SECRET_FILE.rs"), show_file_names);
                        assert!(!outgoing.contains("PRIVATE_BODY"));
                        assert_eq!(payload["timestamps"]["start"], 1234);
                    }
                }
            }
        }
    }

    #[test]
    fn snapshot_has_only_safe_presence_fields() {
        let snapshot = PresenceSnapshot {
            provider: Provider::Codex,
            project: "Discodex".to_string(),
            project_stack: Some("Rust".to_string()),
            current_file: Some("tray.rs".to_string()),
            current_language: Some("Rust".to_string()),
            activity: "Editing files".to_string(),
            phase: Phase::RunningTools,
            started_at_ms: 1234,
            agent: Some("DeepCoder".to_string()),
            reasoning: None,
            step_summary: None,
        };
        assert_eq!(snapshot.project, "Discodex");
        assert_eq!(snapshot.activity, "Editing files");
        assert_eq!(snapshot.started_at_ms, 1234);
        assert_eq!(snapshot.agent.as_deref(), Some("DeepCoder"));
    }

    #[test]
    fn activity_uses_provider_name_and_exact_timestamp() {
        let snapshot = PresenceSnapshot {
            provider: Provider::ClaudeCode,
            project: "Discodex".to_string(),
            project_stack: Some("Rust".to_string()),
            current_file: Some("discord.rs".to_string()),
            current_language: Some("Rust".to_string()),
            activity: "Editing files".to_string(),
            phase: Phase::Thinking,
            started_at_ms: 1_789_187_508_000,
            agent: None,
            reasoning: None,
            step_summary: None,
        };
        let value =
            serde_json::to_value(build_activity(&snapshot, &PrivacySettings::default())).unwrap();
        assert_eq!(value["name"], "Claude Code");
        assert_eq!(value["details"], "Discodex • Rust");
        assert_eq!(value["state"], "discord.rs • Editing files");
        assert_eq!(value["timestamps"]["start"], 1_789_187_508_000_i64);
        assert_eq!(
            value["assets"]["large_image"],
            Provider::ClaudeCode.logo_url()
        );
        assert_eq!(value["assets"]["large_text"], "Claude Code");
    }

    #[test]
    fn codex_activity_uses_public_codex_artwork() {
        let snapshot = PresenceSnapshot {
            provider: Provider::Codex,
            project: "Discodex".to_string(),
            project_stack: Some("Rust".to_string()),
            current_file: None,
            current_language: None,
            activity: "Reviewing tool results".to_string(),
            phase: Phase::Thinking,
            started_at_ms: 1_789_187_508_000,
            agent: None,
            reasoning: None,
            step_summary: None,
        };
        let value =
            serde_json::to_value(build_activity(&snapshot, &PrivacySettings::default())).unwrap();
        let large_image = value["assets"]["large_image"].as_str().unwrap();
        assert_eq!(large_image, Provider::Codex.logo_url());
        assert!(
            large_image.ends_with("/assets/logos/codex.png"),
            "Codex should use its own mark, got {large_image}"
        );
        assert_eq!(value["assets"]["large_text"], "OpenAI Codex");
    }

    #[test]
    fn every_supported_provider_has_rich_presence_logo_asset() {
        for provider in Provider::ALL {
            let snapshot = PresenceSnapshot {
                provider,
                project: "Discodex".to_string(),
                project_stack: Some("Rust".to_string()),
                current_file: None,
                current_language: None,
                activity: "Coding".to_string(),
                phase: Phase::Thinking,
                started_at_ms: 1_789_187_508_000,
                agent: None,
                reasoning: None,
                step_summary: None,
            };
            let value =
                serde_json::to_value(build_activity(&snapshot, &PrivacySettings::default()))
                    .unwrap();
            let assets = &value["assets"];
            assert!(
                assets.is_object(),
                "Provider {provider:?} missing assets in activity"
            );
            assert_eq!(
                assets["large_image"],
                provider.logo_url(),
                "Provider {provider:?} large_image mismatch"
            );
            assert_eq!(
                assets["large_text"],
                provider.display_name(),
                "Provider {provider:?} large_text mismatch"
            );
            assert_eq!(
                assets["small_image"],
                "https://raw.githubusercontent.com/braces157/discodex/main/assets/brand/discodex-512.png?v=2",
                "Provider {provider:?} missing the Discodex badge"
            );
            assert_eq!(assets["small_text"], "Discodex");
            assert_eq!(assets["small_url"], "https://braces157.github.io/discodex/");
        }
    }

    #[test]
    fn activity_includes_agent_and_reasoning_in_discord_presence() {
        let snapshot = PresenceSnapshot {
            provider: Provider::Antigravity,
            project: "Discodex".to_string(),
            project_stack: Some("Rust".to_string()),
            current_file: None,
            current_language: None,
            activity: "Reasoning: Evaluating Request and Identity".to_string(),
            phase: Phase::Thinking,
            started_at_ms: 1_789_187_508_000,
            agent: Some("DeepCoder".to_string()),
            reasoning: Some("Evaluating Request and Identity".to_string()),
            step_summary: None,
        };
        let value = serde_json::to_value(build_activity(
            &snapshot,
            &PrivacySettings {
                share_reasoning: true,
                ..PrivacySettings::default()
            },
        ))
        .unwrap();
        assert_eq!(value["name"], "Google Antigravity");
        assert_eq!(value["details"], "DeepCoder • Discodex • Rust");
        assert_eq!(value["state"], "Evaluating Request and Identity");
        assert_eq!(
            value["assets"]["large_image"],
            Provider::Antigravity.logo_url()
        );
        assert_eq!(
            value["assets"]["large_text"],
            "Google Antigravity • DeepCoder"
        );

        let tool_snapshot = PresenceSnapshot {
            provider: Provider::Antigravity,
            project: "Discodex".to_string(),
            project_stack: Some("Rust".to_string()),
            current_file: Some("discord.rs".to_string()),
            current_language: Some("Rust".to_string()),
            activity: "Editing files".to_string(),
            phase: Phase::RunningTools,
            started_at_ms: 1_789_187_508_000,
            agent: Some("DeepCoder".to_string()),
            reasoning: Some("Evaluating Request and Identity".to_string()),
            step_summary: None,
        };
        let tool_value = serde_json::to_value(build_activity(
            &tool_snapshot,
            &PrivacySettings {
                share_reasoning: true,
                ..PrivacySettings::default()
            },
        ))
        .unwrap();
        assert_eq!(tool_value["details"], "DeepCoder • Discodex • Rust");
        assert_eq!(
            tool_value["state"],
            "discord.rs • Editing files • Evaluating Request and Identity"
        );
        assert_eq!(
            tool_value["assets"]["large_image"],
            Provider::Antigravity.logo_url()
        );
        assert_eq!(
            tool_value["assets"]["large_text"],
            "Google Antigravity • DeepCoder"
        );
    }

    #[test]
    fn publisher_deduplicates_application_ids_and_reports_slot_diagnostics() {
        let empty = DiscordPublisher::new(vec!["  ".to_string()]);
        assert_eq!(empty.slot_count(), 0);
        assert_eq!(empty.diagnostic_status(true), "Application ID missing");

        let dedup =
            DiscordPublisher::new(vec!["111".to_string(), " 111 ".to_string(), "".to_string()]);
        assert_eq!(dedup.slot_count(), 1);
        assert!(
            dedup
                .diagnostic_status(true)
                .contains("secondary_discord_application_id")
        );
        assert!(
            !dedup
                .diagnostic_status(false)
                .contains("secondary_discord_application_id")
        );

        let dual = DiscordPublisher::new(vec!["111".to_string(), "222".to_string()]);
        assert_eq!(dual.slot_count(), 2);
        let status = dual.diagnostic_status(true);
        assert!(status.contains("Slot 1:"));
        assert!(status.contains("Slot 2:"));
        assert!(!dual.all_needed_connected(1));
        assert!(!dual.all_needed_connected(2));
    }

    #[test]
    fn secondary_slot_uses_watching_activity_type_so_discord_renders_both_cards() {
        let snapshot = PresenceSnapshot {
            provider: Provider::ClaudeCode,
            project: "Discodex".to_string(),
            project_stack: Some("Rust".to_string()),
            current_file: None,
            current_language: None,
            activity: "Editing files".to_string(),
            phase: Phase::RunningTools,
            started_at_ms: 1_789_187_508_000,
            agent: None,
            reasoning: None,
            step_summary: None,
        };
        let primary = serde_json::to_value(build_activity_with_type(
            &snapshot,
            &PrivacySettings::default(),
            None,
        ))
        .unwrap();
        assert!(primary.get("type").is_none());

        let secondary = serde_json::to_value(build_activity_with_type(
            &snapshot,
            &PrivacySettings::default(),
            Some(activity::ActivityType::Watching),
        ))
        .unwrap();
        assert_eq!(secondary["type"], 3);
        assert_eq!(secondary["name"], "\u{200b}");
        assert_eq!(secondary["status_display_type"], 2);
        assert_eq!(secondary["details"], "Claude Code");
        assert_eq!(secondary["state"], "Discodex • Rust • Editing files");
    }

    #[test]
    fn discord_presence_shows_step_counts_always_and_gates_step_titles_behind_privacy() {
        let mut snapshot = PresenceSnapshot {
            provider: Provider::T3Code,
            project: "Discodex".to_string(),
            project_stack: Some("Rust".to_string()),
            current_file: Some("t3_code.rs".to_string()),
            current_language: Some("Rust".to_string()),
            activity: "Editing files".to_string(),
            phase: Phase::RunningTools,
            started_at_ms: 1_789_187_508_000,
            agent: Some("gemini-4-neon (high)".to_string()),
            reasoning: None,
            step_summary: Some(StepSummary {
                done: 2,
                total: 4,
                current: Some("Fix Witch Supply and Trading House".to_string()),
            }),
        };

        // Default privacy: share_reasoning=false -> keeps count, hides title.
        let default_payload =
            serde_json::to_value(build_activity(&snapshot, &PrivacySettings::default())).unwrap();
        assert_eq!(
            default_payload["state"],
            "2/4 steps • t3_code.rs • Editing files"
        );
        assert!(!default_payload.to_string().contains("Witch Supply"));

        // Opt-in share_reasoning=true -> shows count + active step title.
        let open = PrivacySettings {
            share_reasoning: true,
            show_project_names: true,
            show_file_names: true,
        };
        let open_tools = serde_json::to_value(build_activity(&snapshot, &open)).unwrap();
        assert_eq!(
            open_tools["state"],
            "2/4 steps • t3_code.rs • Editing files • Fix Witch Supply and Trading House"
        );

        snapshot.phase = Phase::Thinking;
        snapshot.current_file = None;
        let open_thinking = serde_json::to_value(build_activity(&snapshot, &open)).unwrap();
        assert_eq!(
            open_thinking["state"],
            "2/4 steps • Fix Witch Supply and Trading House"
        );

        // Hiding project or file names also suppresses step titles even when share_reasoning=true.
        for privacy in [
            PrivacySettings {
                share_reasoning: true,
                show_project_names: false,
                show_file_names: true,
            },
            PrivacySettings {
                share_reasoning: true,
                show_project_names: true,
                show_file_names: false,
            },
        ] {
            let payload = serde_json::to_value(build_activity(&snapshot, &privacy)).unwrap();
            let text = payload["state"].as_str().unwrap();
            assert!(text.starts_with("2/4 steps • "), "got {text}");
            assert!(!text.contains("Witch Supply"), "leaked title: {text}");
        }
    }

    #[test]
    fn slot_throttle_coalesces_rapid_bursts_skips_identical_payloads_and_gates_healthchecks() {
        let mut throttle = SlotThrottle::default();
        let a = serde_json::json!({ "name": "T3 Code", "state": "Thinking through changes" });
        let b = serde_json::json!({ "name": "T3 Code", "state": "Running command" });

        // First presence sends immediately.
        assert!(throttle.should_send(&a, 1_000, false));
        throttle.mark_sent(a.clone(), 1_000);
        assert_eq!(throttle.next_flush_deadline_ms(), None);

        // Identical rendered payload never re-sends before the 15s healthcheck window.
        assert!(!throttle.should_send(&a, 2_000, false));
        assert!(!throttle.should_send(&a, 15_999, true));
        assert_eq!(throttle.next_flush_deadline_ms(), None);

        // Rapid in-session updates are coalesced until MIN_ACTIVITY_UPDATE_MS elapses.
        assert!(!throttle.should_send(&b, 1_020, false));
        assert_eq!(
            throttle.next_flush_deadline_ms(),
            Some(1_000 + MIN_ACTIVITY_UPDATE_MS)
        );
        assert!(!throttle.should_send(&b, 5_999, false));

        // Reverting back to the currently displayed payload cancels the pending flush.
        assert!(!throttle.should_send(&a, 3_000, false));
        assert_eq!(throttle.next_flush_deadline_ms(), None);

        // Once the cooldown elapses, the latest distinct payload flushes cleanly.
        assert!(!throttle.should_send(&b, 4_000, false));
        assert!(throttle.should_send(&b, 6_000, false));
        throttle.mark_sent(b.clone(), 6_000);
        assert_eq!(throttle.next_flush_deadline_ms(), None);

        // Healthcheck only fires once HEALTHCHECK_MIN_AGE_MS has elapsed since this slot's send.
        assert!(!throttle.should_send(&b, 20_999, true));
        assert!(throttle.should_send(&b, 21_000, true));
        throttle.mark_sent(b.clone(), 21_000);

        // Clearing presence allows the next session to appear immediately.
        throttle.mark_cleared();
        assert!(!throttle.has_activity());
        assert!(throttle.should_send(&a, 21_500, false));
    }
}
