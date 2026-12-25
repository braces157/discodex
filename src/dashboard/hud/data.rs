use super::{
    HUD_MAX_RECENT_ITEMS, HUD_MAX_VISIBLE_AGENTS, HUD_RECENT_DONE_WINDOW_MS, HudAgentRow, HudKind,
    HudMode, HudRecentItem, HudView,
};
use crate::dashboard::{format::format_cost, theme::provider_display};
use crate::{
    config::AppConfig,
    live_agents::{
        self, CompletedAgentEntry, LiveAgentEntry, LiveAgentSnapshot, format_duration_short,
    },
    usage_cache,
};
use gpui::Context;
use std::collections::BTreeSet;

impl HudAgentRow {
    fn from_active(entry: &LiveAgentEntry, now_ms: i64) -> Self {
        let elapsed_ms = if entry.started_at_ms > 0 {
            now_ms.saturating_sub(entry.started_at_ms).max(0) as u64
        } else {
            0
        };
        let mut parts = vec![entry.activity.clone()];
        if let Some(file) = entry.current_file.as_deref().filter(|s| !s.is_empty()) {
            parts.push(file.to_string());
        }
        Self {
            id: entry.id.clone(),
            provider_slug: entry.provider_slug.clone(),
            provider_name: entry.provider_name.clone(),
            project: entry.project.clone(),
            subline: parts.join(" · "),
            kind: HudKind::from_phase(&entry.phase),
            elapsed_ms,
            steps: entry.steps.clone(),
        }
    }

    fn from_completed(entry: &CompletedAgentEntry) -> Self {
        let subline = match entry.agent.as_deref().filter(|s| !s.is_empty()) {
            Some(agent) => format!("Finished · {agent}"),
            None => "Finished run".to_string(),
        };
        Self {
            id: format!("done:{}:{}", entry.id, entry.completed_at_ms),
            provider_slug: entry.provider_slug.clone(),
            provider_name: entry.provider_name.clone(),
            project: entry.project.clone(),
            subline,
            kind: HudKind::Done,
            elapsed_ms: entry.duration_ms,
            steps: entry.steps.clone(),
        }
    }
}

impl HudView {
    pub(super) fn refresh_config_if_changed(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.config_path.as_deref() else {
            return;
        };
        let stamp = usage_cache::cache_file_stamp(path);
        if stamp == self.config_stamp {
            return;
        }
        if let Ok(cfg) = AppConfig::load(path) {
            self.config_stamp = stamp;
            let theme = cfg.theme();
            let next_pet = cfg.hud.resolved_pet(theme);
            if self.hud_settings.resolved_pet(self.theme).id != next_pet.id {
                if let Some(previous) = self.pet.take() {
                    cx.drop_image(previous, None);
                }
                self.pet = next_pet.load();
            }
            self.theme = theme;
            self.hud_settings = cfg.hud;
            self.notifications = cfg.notifications;
            cx.notify();
        }
    }

    pub(super) fn refresh_usage_if_changed(&mut self) -> bool {
        let (Some(cache_path), Some(scope_key)) = (
            self.usage_cache_path.as_deref(),
            self.usage_scope_key.as_deref(),
        ) else {
            return false;
        };
        let Some(stamp) = usage_cache::cache_file_stamp(cache_path) else {
            return false;
        };
        let today = usage_cache::current_local_date();
        if self
            .usage_stamp
            .as_ref()
            .is_some_and(|(prev_stamp, prev_date)| *prev_stamp == stamp && *prev_date == today)
        {
            return false;
        }
        let (loaded, stable_stamp) = usage_cache::load_cache_with_stamp(cache_path, scope_key);
        if let Some(cached) = loaded {
            let (cost, recent) = extract_usage_cost_and_recent(cached, &today);
            self.today_cost_usd = cost;
            self.cached_usage_recent = recent;
            if let Some(stable) = stable_stamp {
                self.usage_stamp = Some((stable, today));
            }
            return true;
        }
        false
    }

    pub(super) fn reload_live(
        &mut self,
        force_usage: bool,
        force_rebuild: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut live_changed = false;
        if let Some(path) = self.live_path.as_deref() {
            let stamp = usage_cache::cache_file_stamp(path);
            if stamp != self.live_stamp
                && let Ok(snap) = live_agents::try_load_live_snapshot_checked(path)
            {
                self.live_stamp = stamp;
                self.last_live_snap = Some(snap);
                live_changed = true;
            }
        }
        let usage_changed = force_usage && self.refresh_usage_if_changed();
        let needs_elapsed_tick = self.mode != HudMode::Resting && !self.rows.is_empty();
        if live_changed || force_rebuild || needs_elapsed_tick {
            let now_ms = crate::now_ms();
            if let Some(snap) = self.last_live_snap.as_ref() {
                self.rows = build_hud_rows(snap, now_ms, self.show_recent_done);
            }
        }
        if live_changed || usage_changed || force_rebuild {
            self.recent_history =
                merge_recent_history(self.last_live_snap.as_ref(), &self.cached_usage_recent);
            let valid_ids: BTreeSet<&str> = self.rows.iter().map(|r| r.id.as_str()).collect();
            self.expanded_steps
                .retain(|id| valid_ids.contains(id.as_str()));
            self.sync_targets(cx);
        }
        live_changed || usage_changed || needs_elapsed_tick
    }
}

pub(super) fn build_hud_rows(
    snap: &LiveAgentSnapshot,
    now_ms: i64,
    peek: bool,
) -> Vec<HudAgentRow> {
    let mut rows: Vec<HudAgentRow> = snap
        .active
        .iter()
        .map(|entry| HudAgentRow::from_active(entry, now_ms))
        .collect();

    if peek {
        for done in &snap.recent_completed {
            if now_ms.saturating_sub(done.completed_at_ms) <= HUD_RECENT_DONE_WINDOW_MS {
                rows.push(HudAgentRow::from_completed(done));
                if rows.len() >= HUD_MAX_VISIBLE_AGENTS {
                    break;
                }
            }
        }
    }

    rows.sort_by_key(|row| match row.kind {
        HudKind::Input => 0_u8,
        HudKind::Done => 1,
        HudKind::Run => 2,
        HudKind::Plan => 3,
        HudKind::Waiting => 4,
        HudKind::Idle => 5,
    });
    rows
}

pub(super) fn extract_usage_cost_and_recent(
    cached: usage_cache::CachedUsage,
    today: &str,
) -> (Option<f64>, Vec<HudRecentItem>) {
    let cost = cached
        .bundle
        .week
        .daily
        .iter()
        .find(|d| d.date == today)
        .and_then(|d| d.estimated_cost_usd)
        .filter(|c| c.is_finite() && *c > 0.0);

    let mut sessions = cached.bundle.week.sessions;
    sessions.sort_by_key(|b| std::cmp::Reverse(b.last_seen_ms));
    let mut recent = Vec::new();
    for s in sessions.into_iter().take(6) {
        let provider_name = provider_display(&s.provider);
        let project = if s.project.trim().is_empty() {
            provider_name.clone()
        } else {
            s.project
        };
        let mut parts = Vec::new();
        if !s.primary_model.is_empty() {
            parts.push(s.primary_model);
        }
        if let Some(c) = s.estimated_cost_usd.filter(|c| c.is_finite() && *c > 0.0) {
            parts.push(format_cost((Some(c), s.cost_partial)));
        }
        if parts.is_empty() {
            parts.push("Recent session".to_string());
        }
        recent.push(HudRecentItem {
            provider_slug: s.provider,
            provider_name,
            project,
            subline: parts.join(" · "),
            last_seen_ms: s.last_seen_ms,
        });
    }
    (cost, recent)
}

impl HudRecentItem {
    fn same_provider_project_within_minute(&self, other: &Self) -> bool {
        self.provider_slug == other.provider_slug
            && self.project == other.project
            && self.last_seen_ms.abs_diff(other.last_seen_ms) < 60_000
    }
}

pub(super) fn merge_recent_history(
    live_snap: Option<&LiveAgentSnapshot>,
    usage_recent: &[HudRecentItem],
) -> Vec<HudRecentItem> {
    let mut recent: Vec<HudRecentItem> = Vec::with_capacity(usage_recent.len() + 6);
    if let Some(snap) = live_snap {
        for done in &snap.recent_completed {
            let mut parts = Vec::new();
            if let Some(agent) = done.agent.as_deref().filter(|s| !s.is_empty()) {
                parts.push(agent.to_string());
            }
            if done.duration_ms > 0 {
                parts.push(format_duration_short(done.duration_ms));
            }
            if parts.is_empty() {
                parts.push("Completed run".to_string());
            }
            recent.push(HudRecentItem {
                provider_slug: done.provider_slug.clone(),
                provider_name: done.provider_name.clone(),
                project: done.project.clone(),
                subline: parts.join(" · "),
                last_seen_ms: done.completed_at_ms,
            });
        }
    }
    recent.extend(usage_recent.iter().cloned());

    recent.sort_by_key(|b| std::cmp::Reverse(b.last_seen_ms));
    let mut deduped: Vec<HudRecentItem> = Vec::new();
    for item in recent {
        if deduped
            .iter()
            .any(|existing| existing.same_provider_project_within_minute(&item))
        {
            continue;
        }
        deduped.push(item);
        if deduped.len() >= HUD_MAX_RECENT_ITEMS {
            break;
        }
    }

    deduped
}
