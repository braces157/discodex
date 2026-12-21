use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};

use crate::{
    discord::PresenceSnapshot,
    events::{MAX_CAPTURED_STEPS, ParsedEvent, StepItem, StepStatus, StepSummary, ToolActivity},
    provider::Provider,
};

const TERMINAL_DEBOUNCE_MS: i64 = 4_000;
const WAITING_STALE_MULTIPLIER: i64 = 10;

fn session_max_age_ms(phase: Phase, base_max_age_ms: i64) -> i64 {
    match phase {
        Phase::Waiting | Phase::WaitingForInput => {
            base_max_age_ms.saturating_mul(WAITING_STALE_MULTIPLIER)
        }
        Phase::Thinking | Phase::RunningTools => base_max_age_ms,
    }
}

fn is_waiting_input_label(label: &str) -> bool {
    matches!(label, "Waiting for input" | "Needs approval")
}

fn is_passive_waiting_label(label: &str) -> bool {
    label.starts_with("Waiting on ")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Waiting,
    Thinking,
    RunningTools,
    WaitingForInput,
}

impl Phase {
    pub fn label(self) -> &'static str {
        match self {
            Self::Waiting => "Waiting",
            Self::Thinking => "Thinking",
            Self::RunningTools => "Running tools",
            Self::WaitingForInput => "Needs input",
        }
    }

    pub fn priority_rank(self) -> u8 {
        match self {
            Self::WaitingForInput => 3,
            Self::RunningTools => 2,
            Self::Thinking => 1,
            Self::Waiting => 0,
        }
    }
}

#[derive(Debug, Clone)]
struct SessionState {
    provider: Provider,
    project: String,
    project_inherited: bool,
    project_stack: Option<String>,
    current_file: Option<String>,
    current_language: Option<String>,
    activity: String,
    active: bool,
    stale_expired: bool,
    phase: Phase,
    started_at_ms: i64,
    last_activity_ms: i64,
    terminal_deadline_ms: Option<i64>,
    deepseek_subagent_work: bool,
    t3_delegated: bool,
    agent: Option<String>,
    reasoning: Option<String>,
    active_tools: HashMap<String, ToolActivity>,
    background_tasks: HashMap<String, String>,
    pending_daemon_tasks: usize,
    steps: Vec<StepItem>,
    step_ids: Vec<Option<String>>,
    next_task_id: usize,
}

impl Default for SessionState {
    fn default() -> Self {
        Self {
            provider: Provider::Codex,
            project: "AI session".to_string(),
            project_inherited: false,
            project_stack: None,
            current_file: None,
            current_language: None,
            activity: "Thinking through changes".to_string(),
            active: false,
            stale_expired: false,
            phase: Phase::Thinking,
            started_at_ms: 0,
            last_activity_ms: 0,
            terminal_deadline_ms: None,
            deepseek_subagent_work: false,
            t3_delegated: false,
            agent: None,
            reasoning: None,
            active_tools: HashMap::new(),
            background_tasks: HashMap::new(),
            pending_daemon_tasks: 0,
            steps: Vec::new(),
            step_ids: Vec::new(),
            next_task_id: 0,
        }
    }
}

impl SessionState {
    fn touch_active(&mut self, now_ms: i64) {
        self.active = true;
        self.stale_expired = false;
        if self.started_at_ms == 0 {
            self.started_at_ms = now_ms;
        }
        self.last_activity_ms = now_ms;
        self.terminal_deadline_ms = None;
    }

    fn clear_steps(&mut self) {
        self.steps.clear();
        self.step_ids.clear();
    }

    fn waiting_tracked_tool(&self) -> Option<&ToolActivity> {
        self.active_tools
            .values()
            .find(|activity| is_waiting_input_label(&activity.label))
    }

    fn running_tracked_tool(&self) -> Option<&ToolActivity> {
        self.active_tools.values().find(|activity| {
            !is_waiting_input_label(&activity.label) && !is_passive_waiting_label(&activity.label)
        })
    }

    fn best_tracked_tool(&self) -> Option<&ToolActivity> {
        self.waiting_tracked_tool()
            .or_else(|| self.running_tracked_tool())
            .or_else(|| self.active_tools.values().next())
    }

    fn background_wait_label(&self) -> Option<String> {
        let count = self.background_tasks.len();
        if count == 0 {
            return None;
        }
        if count == 1 {
            return self.background_tasks.values().next().cloned();
        }
        let mut unique = self.background_tasks.values();
        let first = unique.next().map(String::as_str).unwrap_or("");
        if unique.all(|label| label == first) {
            let plural = match first {
                "Waiting on timer" => format!("Waiting on {count} timers"),
                "Waiting on subagent" => format!("Waiting on {count} subagents"),
                "Waiting on background task" => format!("Waiting on {count} background tasks"),
                _ => first.to_string(),
            };
            Some(plural)
        } else {
            Some(format!("Waiting on {count} background tasks"))
        }
    }
    fn start_tool(&mut self, activity: ToolActivity, now_ms: i64) {
        self.active = true;
        self.stale_expired = false;
        if self.started_at_ms == 0 {
            self.started_at_ms = now_ms;
        }
        self.phase = if is_waiting_input_label(&activity.label) {
            Phase::WaitingForInput
        } else if is_passive_waiting_label(&activity.label) {
            Phase::Waiting
        } else {
            Phase::RunningTools
        };
        self.activity = activity.label;
        self.current_file = activity.file;
        self.current_language = activity.language;
        self.last_activity_ms = now_ms;
        self.terminal_deadline_ms = None;
    }

    fn finish_tool(&mut self, now_ms: i64) {
        if self.active {
            self.phase = Phase::Thinking;
            self.activity = "Reviewing tool results".to_string();
            self.last_activity_ms = now_ms;
            self.terminal_deadline_ms = None;
        }
    }
}

#[derive(Debug, Default)]
pub struct ActivityState {
    sessions: HashMap<PathBuf, SessionState>,
    suppressed_subagents: HashSet<(Provider, String)>,
    completed_runs: Vec<crate::live_agents::CompletedAgentEntry>,
}

fn is_default_project(project: &str, provider: Provider) -> bool {
    project == "AI session" || project == provider.display_name()
}

impl ActivityState {
    pub(crate) fn is_t3_delegated(&self, path: &Path) -> bool {
        self.sessions.get(path).is_some_and(|s| s.t3_delegated)
    }

    pub(crate) fn mark_t3_delegated(&mut self, path: &Path) {
        self.sessions
            .entry(path.to_path_buf())
            .or_default()
            .t3_delegated = true;
    }

    fn is_suppressed_subagent(&self, provider: Provider, path_lower: &str) -> bool {
        self.suppressed_subagents
            .iter()
            .any(|(sub_provider, id)| *sub_provider == provider && path_lower.contains(id.as_str()))
    }
    pub fn has_direct_project(&self, path: &Path) -> bool {
        self.sessions.get(path).is_some_and(|session| {
            !is_default_project(&session.project, session.provider) && !session.project_inherited
        })
    }

    pub fn provider_last_activity(&self, provider: Provider) -> Option<i64> {
        self.sessions
            .values()
            .filter(|session| session.provider == provider && session.last_activity_ms > 0)
            .map(|session| session.last_activity_ms)
            .max()
    }

    pub fn apply(&mut self, path: &Path, provider: Provider, event: ParsedEvent, now_ms: i64) {
        let path_lower = path.to_string_lossy().to_ascii_lowercase();
        if self.is_suppressed_subagent(provider, &path_lower) {
            self.sessions.remove(path);
            return;
        }

        let session = self.sessions.entry(path.to_path_buf()).or_default();
        session.provider = provider;

        match event {
            ParsedEvent::AgentDetected { agent } => {
                session.agent = Some(agent);
            }
            ParsedEvent::SubagentSpawned {
                conversation_id, ..
            } => {
                if session.active {
                    session.last_activity_ms = now_ms;
                }
                if provider == Provider::DeepSeekHarness {
                    session.deepseek_subagent_work = true;
                }
                let id_lower = conversation_id.trim().to_ascii_lowercase();
                if !id_lower.is_empty() && !path_lower.contains(&id_lower) {
                    self.suppressed_subagents
                        .insert((provider, id_lower.clone()));
                    self.sessions.retain(|sess_path, sess| {
                        sess_path == path
                            || sess.provider != provider
                            || !sess_path
                                .to_string_lossy()
                                .to_ascii_lowercase()
                                .contains(&id_lower)
                    });
                }
            }
            ParsedEvent::SessionMetadata { project, cwd } => {
                let stack = detect_project_stack(Path::new(&cwd));
                session.project = project.clone();
                session.project_inherited = false;
                session.project_stack = stack.clone();

                for sess in self.sessions.values_mut() {
                    if sess.provider == provider && is_default_project(&sess.project, sess.provider)
                    {
                        sess.project = project.clone();
                        sess.project_inherited = true;
                        sess.project_stack = stack.clone();
                    }
                }
            }
            ParsedEvent::TaskStarted { started_at_ms } => {
                session.active_tools.clear();
                session.pending_daemon_tasks = 0;
                session.clear_steps();
                session.active = true;
                session.stale_expired = false;
                session.phase = Phase::Thinking;
                session.current_file = None;
                session.current_language = None;
                session.activity = "Planning changes".to_string();
                session.started_at_ms = started_at_ms;
                session.last_activity_ms = now_ms;
                session.terminal_deadline_ms = None;
                session.deepseek_subagent_work = false;
            }
            ParsedEvent::Thinking { reasoning } => {
                session.active = true;
                session.stale_expired = false;
                if session.started_at_ms == 0 {
                    session.started_at_ms = now_ms;
                }
                session.phase = Phase::Thinking;
                if let Some(r) = reasoning {
                    session.reasoning = Some(r);
                }
                session.activity = "Thinking through changes".to_string();
                session.last_activity_ms = now_ms;
                session.terminal_deadline_ms = None;
            }
            ParsedEvent::WaitingForInput { activity } => {
                session.touch_active(now_ms);
                session.phase = Phase::WaitingForInput;
                session.activity = activity;
            }
            ParsedEvent::Waiting {
                activity,
                started_at_ms,
            } => {
                session.active_tools.clear();
                session.current_file = None;
                session.current_language = None;
                session.reasoning = None;
                session.active = true;
                session.stale_expired = false;
                session.phase = Phase::Waiting;
                session.activity = activity;
                if let Some(started) = started_at_ms {
                    session.started_at_ms = started;
                } else if session.started_at_ms == 0 {
                    session.started_at_ms = now_ms;
                }
                session.last_activity_ms = now_ms;
                session.terminal_deadline_ms = None;
            }
            ParsedEvent::WaitEnded => {
                if session.active && session.phase == Phase::Waiting {
                    session.active_tools.clear();
                    session.background_tasks.clear();
                    session.pending_daemon_tasks = 0;
                    session.clear_steps();
                    session.active = false;
                    session.stale_expired = false;
                    session.terminal_deadline_ms = None;
                    session.last_activity_ms = now_ms;
                    session.reasoning = None;
                }
            }
            ParsedEvent::DaemonToolStarted => {
                session.pending_daemon_tasks = session.pending_daemon_tasks.saturating_add(1);
            }
            ParsedEvent::BackgroundTaskStarted { task_id, activity } => {
                if session.pending_daemon_tasks > 0 {
                    session.pending_daemon_tasks -= 1;
                } else {
                    session.touch_active(now_ms);
                    session.background_tasks.insert(task_id, activity);
                }
            }
            ParsedEvent::BackgroundTaskFinished { task_id } => {
                session.background_tasks.remove(&task_id);
            }
            ParsedEvent::BackgroundTasksCleared => {
                session.background_tasks.clear();
                session.pending_daemon_tasks = 0;
                if session.active && session.phase == Phase::Waiting {
                    session.active_tools.clear();
                    session.clear_steps();
                    session.active = false;
                    session.stale_expired = false;
                    session.terminal_deadline_ms = None;
                    session.last_activity_ms = now_ms;
                    session.reasoning = None;
                }
            }
            ParsedEvent::ToolStarted { activity } => {
                session.start_tool(activity, now_ms);
            }
            ParsedEvent::ToolFinished => {
                if session.pending_daemon_tasks > 0 {
                    session.pending_daemon_tasks -= 1;
                }
                session.finish_tool(now_ms);
            }
            ParsedEvent::TrackedToolStarted { call_id, activity } => {
                session.active_tools.insert(call_id, activity.clone());
                let effective = if is_waiting_input_label(&activity.label) {
                    activity
                } else if let Some(waiting) = session.waiting_tracked_tool().cloned() {
                    waiting
                } else if !is_passive_waiting_label(&activity.label) {
                    activity
                } else if let Some(running) = session.running_tracked_tool().cloned() {
                    running
                } else {
                    activity
                };
                session.start_tool(effective, now_ms);
            }
            ParsedEvent::TrackedToolFinished { call_id } => {
                let removed = session.active_tools.remove(&call_id).is_some();
                if session.active && removed {
                    if let Some(activity) = session.best_tracked_tool().cloned() {
                        session.start_tool(activity, now_ms);
                    } else {
                        session.finish_tool(now_ms);
                    }
                }
            }
            ParsedEvent::StepsUpdated { steps } => {
                session.touch_active(now_ms);
                session.step_ids = vec![None; steps.len()];
                session.steps = steps;
                session.next_task_id = session.steps.len();
            }
            ParsedEvent::StepCreated { title } => {
                session.touch_active(now_ms);
                session.next_task_id = session.next_task_id.saturating_add(1);
                if session.steps.len() < MAX_CAPTURED_STEPS {
                    session.steps.push(StepItem {
                        title,
                        status: StepStatus::Pending,
                    });
                    session
                        .step_ids
                        .push(Some(session.next_task_id.to_string()));
                }
            }
            ParsedEvent::StepStatusChanged {
                task_id,
                title,
                status,
                deleted,
            } => {
                session.touch_active(now_ms);
                let index = session
                    .step_ids
                    .iter()
                    .position(|id| id.as_deref() == Some(task_id.as_str()))
                    .or_else(|| {
                        task_id
                            .parse::<usize>()
                            .ok()
                            .and_then(|n| n.checked_sub(1))
                            .filter(|&i| {
                                i < session.steps.len()
                                    && session
                                        .step_ids
                                        .get(i)
                                        .and_then(|id| id.as_deref())
                                        .is_none()
                            })
                    });
                if let Some(idx) = index {
                    if deleted {
                        session.steps.remove(idx);
                        session.step_ids.remove(idx);
                    } else {
                        if let Some(new_title) = title {
                            session.steps[idx].title = new_title;
                        }
                        if let Some(new_status) = status {
                            session.steps[idx].status = new_status;
                        }
                    }
                }
            }
            ParsedEvent::StepAdvance => {
                session.touch_active(now_ms);
                if let Some(in_prog) = session
                    .steps
                    .iter()
                    .position(|s| s.status == StepStatus::InProgress)
                {
                    session.steps[in_prog].status = StepStatus::Done;
                    if let Some(next) = session.steps[in_prog + 1..]
                        .iter_mut()
                        .find(|s| s.status == StepStatus::Pending)
                    {
                        next.status = StepStatus::InProgress;
                    }
                } else if let Some(first_pending) = session
                    .steps
                    .iter_mut()
                    .find(|s| s.status == StepStatus::Pending)
                {
                    first_pending.status = StepStatus::InProgress;
                }
            }
            ParsedEvent::TerminalCandidate => {
                session.pending_daemon_tasks = 0;
                if session.active {
                    if let Some(wait_activity) = session.background_wait_label() {
                        session.active_tools.clear();
                        session.current_file = None;
                        session.current_language = None;
                        session.reasoning = None;
                        session.phase = Phase::Waiting;
                        session.activity = wait_activity;
                        session.last_activity_ms = now_ms;
                        session.terminal_deadline_ms = None;
                    } else {
                        session.phase = Phase::Thinking;
                        session.activity = "Wrapping up".to_string();
                        session.last_activity_ms = now_ms;
                        session.terminal_deadline_ms = Some(now_ms + TERMINAL_DEBOUNCE_MS);
                    }
                }
            }
            ParsedEvent::Completed => {
                let can_complete = session.active || session.stale_expired;
                let suppress_completion = session.t3_delegated
                    || (provider == Provider::DeepSeekHarness && session.deepseek_subagent_work);
                let completed = (can_complete && !suppress_completion)
                    .then(|| build_completed_entry(path, session, now_ms));
                session.active_tools.clear();
                session.background_tasks.clear();
                session.pending_daemon_tasks = 0;
                session.clear_steps();
                session.active = false;
                session.stale_expired = false;
                session.terminal_deadline_ms = None;
                session.last_activity_ms = now_ms;
                session.reasoning = None;
                session.deepseek_subagent_work = false;
                if let Some(entry) = completed {
                    self.completed_runs.push(entry);
                }
            }
        }
    }

    pub fn expire_terminal_candidates(&mut self, now_ms: i64) {
        let mut completed = Vec::new();
        for (path, session) in &mut self.sessions {
            if session.active
                && session
                    .terminal_deadline_ms
                    .is_some_and(|deadline| now_ms >= deadline)
            {
                completed.push(build_completed_entry(path, session, now_ms));
                session.clear_steps();
                session.active = false;
                session.stale_expired = false;
                session.terminal_deadline_ms = None;
            }
        }
        self.completed_runs.extend(completed);
    }

    pub fn discard_stale_active(&mut self, now_ms: i64, max_age_ms: i64) {
        for session in self.sessions.values_mut() {
            let effective_max_age = session_max_age_ms(session.phase, max_age_ms);
            if session.active && now_ms.saturating_sub(session.last_activity_ms) > effective_max_age
            {
                session.active = false;
                session.stale_expired = true;
                session.active_tools.clear();
                session.background_tasks.clear();
                session.pending_daemon_tasks = 0;
                session.terminal_deadline_ms = None;
            }
        }
    }

    /// Removes a session whose backing log file was deleted or explicitly released,
    /// clearing it from active presence without emitting a false completion alert.
    pub fn remove_session(&mut self, path: &Path) {
        self.sessions.remove(path);
    }

    pub fn active_session_paths(&self) -> Vec<(PathBuf, Provider)> {
        self.sessions
            .iter()
            .filter(|(_, session)| session.active)
            .map(|(path, session)| (path.clone(), session.provider))
            .collect()
    }

    /// Discards historical completions and stale-expiry markers accumulated during startup bootstrap
    /// so pre-existing old logs never trigger completion alerts.
    pub fn clear_bootstrap_completion_state(&mut self) {
        self.completed_runs.clear();
        for session in self.sessions.values_mut() {
            session.stale_expired = false;
        }
    }

    pub fn next_terminal_deadline_ms(&self) -> Option<i64> {
        self.sessions
            .values()
            .filter(|session| session.active)
            .filter_map(|session| session.terminal_deadline_ms)
            .min()
    }

    pub fn next_stale_deadline_ms(&self, max_age_ms: i64) -> Option<i64> {
        self.sessions
            .values()
            .filter(|session| session.active)
            .map(|session| {
                let effective_max_age = session_max_age_ms(session.phase, max_age_ms);
                session.last_activity_ms.saturating_add(effective_max_age)
            })
            .min()
    }

    #[cfg(test)]
    pub fn selected_presence(&self) -> Option<PresenceSnapshot> {
        self.selected_presences(1, &[], None).into_iter().next()
    }

    pub fn selected_presences(
        &self,
        max_slots: usize,
        priority: &[Provider],
        foreground: Option<PresenceSnapshot>,
    ) -> Vec<PresenceSnapshot> {
        if max_slots == 0 {
            return Vec::new();
        }

        let mut best_by_provider: HashMap<Provider, &SessionState> = HashMap::new();
        for session in self.sessions.values().filter(|session| session.active) {
            let replace = best_by_provider.get(&session.provider).is_none_or(|cur| {
                (session.phase.priority_rank(), session.last_activity_ms)
                    > (cur.phase.priority_rank(), cur.last_activity_ms)
            });
            if replace {
                best_by_provider.insert(session.provider, session);
            }
        }

        let mut candidates: Vec<(PresenceSnapshot, bool, i64)> = best_by_provider
            .values()
            .map(|session| {
                (
                    PresenceSnapshot {
                        provider: session.provider,
                        project: session.project.clone(),
                        project_stack: session.project_stack.clone(),
                        current_file: session.current_file.clone(),
                        current_language: session.current_language.clone(),
                        activity: session.activity.clone(),
                        phase: session.phase,
                        started_at_ms: session.started_at_ms,
                        agent: session.agent.clone(),
                        reasoning: session.reasoning.clone(),
                        step_summary: StepSummary::from_steps(&session.steps),
                    },
                    true,
                    session.last_activity_ms,
                )
            })
            .collect();

        if let Some(fg) = foreground
            && !best_by_provider.contains_key(&fg.provider)
        {
            let ts = fg.started_at_ms;
            candidates.push((fg, false, ts));
        }

        candidates.sort_by(|a, b| compare_candidates(a, b, priority));
        candidates
            .into_iter()
            .take(max_slots)
            .map(|(snapshot, _, _)| snapshot)
            .collect()
    }

    /// Returns all currently active rich sessions across every harness as privacy-safe
    /// live agent entries (using opaque session handles, never raw file paths or reasoning).
    pub fn all_active_live_agents(&self) -> Vec<crate::live_agents::LiveAgentEntry> {
        let mut entries: Vec<crate::live_agents::LiveAgentEntry> = self
            .sessions
            .iter()
            .filter(|(_, session)| {
                session.active && (!session.t3_delegated || session.phase == Phase::WaitingForInput)
            })
            .map(|(path, session)| {
                let slug = session.provider.logo_slug();
                let id = crate::live_agents::opaque_live_id(slug, &path.to_string_lossy());
                crate::live_agents::LiveAgentEntry {
                    id,
                    provider_slug: slug.to_owned(),
                    provider_name: session.provider.display_name().to_owned(),
                    project: session.project.clone(),
                    project_stack: session.project_stack.clone(),
                    current_file: session.current_file.clone(),
                    current_language: session.current_language.clone(),
                    activity: session.activity.clone(),
                    phase: session.phase.label().to_owned(),
                    agent: session.agent.clone(),
                    started_at_ms: session.started_at_ms,
                    last_activity_ms: session.last_activity_ms,
                    active_tools_count: session.active_tools.len(),
                    steps: session.steps.clone(),
                }
            })
            .collect();
        entries.sort_by(|a, b| {
            crate::live_agents::phase_priority(&b.phase)
                .cmp(&crate::live_agents::phase_priority(&a.phase))
                .then_with(|| b.last_activity_ms.cmp(&a.last_activity_ms))
                .then_with(|| a.provider_slug.cmp(&b.provider_slug))
        });
        entries
    }

    /// Drains explicit session completions recorded since the previous call
    /// (excluding inactivity expirations from `discard_stale_active`).
    pub fn take_completed_live_agents(&mut self) -> Vec<crate::live_agents::CompletedAgentEntry> {
        std::mem::take(&mut self.completed_runs)
    }
}

fn build_completed_entry(
    path: &Path,
    session: &SessionState,
    completed_at_ms: i64,
) -> crate::live_agents::CompletedAgentEntry {
    let slug = session.provider.logo_slug();
    let start = if session.started_at_ms > 0 {
        session.started_at_ms
    } else {
        session.last_activity_ms
    };
    let duration_ms = completed_at_ms.saturating_sub(start).max(0) as u64;
    crate::live_agents::CompletedAgentEntry {
        id: crate::live_agents::opaque_live_id(slug, &path.to_string_lossy()),
        provider_slug: slug.to_owned(),
        provider_name: session.provider.display_name().to_owned(),
        project: session.project.clone(),
        agent: session.agent.clone(),
        started_at_ms: start,
        completed_at_ms,
        duration_ms,
        steps: session.steps.clone(),
    }
}

fn compare_candidates(
    a: &(PresenceSnapshot, bool, i64),
    b: &(PresenceSnapshot, bool, i64),
    priority: &[Provider],
) -> std::cmp::Ordering {
    let rank_a = priority.iter().position(|&p| p == a.0.provider);
    let rank_b = priority.iter().position(|&p| p == b.0.provider);
    match (rank_a, rank_b) {
        (Some(ra), Some(rb)) => return ra.cmp(&rb),
        (Some(_), None) => return std::cmp::Ordering::Less,
        (None, Some(_)) => return std::cmp::Ordering::Greater,
        (None, None) => {}
    }

    // T3 Code orchestrates underlying CLIs (Codex, Claude Code, etc.);
    // prefer its active thread over simultaneously emitting child logs
    // unless the user's explicit priority list specifies another order.
    b.1.cmp(&a.1)
        .then_with(|| (b.0.provider == Provider::T3Code).cmp(&(a.0.provider == Provider::T3Code)))
        .then_with(|| b.0.phase.priority_rank().cmp(&a.0.phase.priority_rank()))
        .then_with(|| b.2.cmp(&a.2))
        .then_with(|| provider_order(a.0.provider).cmp(&provider_order(b.0.provider)))
}

fn provider_order(provider: Provider) -> usize {
    Provider::ALL
        .iter()
        .position(|&p| p == provider)
        .unwrap_or(usize::MAX)
}

fn detect_project_stack(cwd: &Path) -> Option<String> {
    if cwd.join("Cargo.toml").exists() {
        return Some("Rust".to_string());
    }
    if cwd.join("tsconfig.json").exists() {
        if package_json_mentions(cwd, "react") {
            return Some("React • TypeScript".to_string());
        }
        return Some("TypeScript".to_string());
    }
    if cwd.join("package.json").exists() {
        if package_json_mentions(cwd, "react") {
            return Some("React • JavaScript".to_string());
        }
        if package_json_mentions(cwd, "vue") {
            return Some("Vue • JavaScript".to_string());
        }
        if package_json_mentions(cwd, "svelte") {
            return Some("Svelte • JavaScript".to_string());
        }
        return Some("JavaScript".to_string());
    }
    if cwd.join("pyproject.toml").exists()
        || cwd.join("requirements.txt").exists()
        || cwd.join("setup.py").exists()
    {
        return Some("Python".to_string());
    }
    if cwd.join("go.mod").exists() {
        return Some("Go".to_string());
    }
    if cwd.join("pom.xml").exists() || cwd.join("build.gradle").exists() {
        return Some("Java".to_string());
    }
    if cwd.join("Package.swift").exists() {
        return Some("Swift".to_string());
    }
    if let Ok(entries) = std::fs::read_dir(cwd) {
        for entry in entries.flatten().take(128) {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if name.ends_with(".csproj") || name.ends_with(".sln") {
                return Some(".NET".to_string());
            }
        }
    }
    None
}

fn package_json_mentions(cwd: &Path, package: &str) -> bool {
    std::fs::read_to_string(cwd.join("package.json"))
        .ok()
        .is_some_and(|text| text.contains(&format!("\"{package}\"")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start(state: &mut ActivityState, path: &str, at: i64) {
        state.apply(
            Path::new(path),
            Provider::Codex,
            ParsedEvent::SessionMetadata {
                project: path.to_string(),
                cwd: path.to_string(),
            },
            at,
        );
        state.apply(
            Path::new(path),
            Provider::Codex,
            ParsedEvent::TaskStarted { started_at_ms: at },
            at,
        );
    }

    #[test]
    fn state_machine_thinking_tools_thinking_idle() {
        let mut state = ActivityState::default();
        let path = Path::new("one");
        start(&mut state, "one", 1_000);
        assert_eq!(state.selected_presence().unwrap().phase, Phase::Thinking);
        state.apply(
            path,
            Provider::Codex,
            ParsedEvent::ToolStarted {
                activity: crate::events::ToolActivity {
                    label: "Building Rust project".to_string(),
                    file: None,
                    language: None,
                },
            },
            2_000,
        );
        assert_eq!(
            state.selected_presence().unwrap().phase,
            Phase::RunningTools
        );
        state.apply(path, Provider::Codex, ParsedEvent::ToolFinished, 3_000);
        assert_eq!(state.selected_presence().unwrap().phase, Phase::Thinking);
        state.apply(path, Provider::Codex, ParsedEvent::Completed, 4_000);
        assert!(state.selected_presence().is_none());
    }

    #[test]
    fn antigravity_state_machine_tracks_tools_and_project() {
        let mut state = ActivityState::default();
        let path = Path::new("transcript.jsonl");
        state.apply(
            path,
            Provider::Antigravity,
            ParsedEvent::TaskStarted {
                started_at_ms: 1_000,
            },
            1_000,
        );
        state.apply(
            path,
            Provider::Antigravity,
            ParsedEvent::SessionMetadata {
                project: "Discodex".to_string(),
                cwd: env!("CARGO_MANIFEST_DIR").to_string(),
            },
            1_000,
        );

        let presence = state.selected_presence().unwrap();
        assert_eq!(presence.provider, Provider::Antigravity);
        assert_eq!(presence.project, "Discodex");
        assert_eq!(presence.project_stack, Some("Rust".to_string()));
        assert_eq!(presence.phase, Phase::Thinking);

        state.apply(
            path,
            Provider::Antigravity,
            ParsedEvent::ToolStarted {
                activity: crate::events::ToolActivity {
                    label: "Reading project files".to_string(),
                    file: Some("provider.rs".to_string()),
                    language: Some("Rust".to_string()),
                },
            },
            2_000,
        );

        let presence = state.selected_presence().unwrap();
        assert_eq!(presence.phase, Phase::RunningTools);
        assert_eq!(presence.activity, "Reading project files");
        assert_eq!(presence.current_file.as_deref(), Some("provider.rs"));
        assert_eq!(presence.current_language.as_deref(), Some("Rust"));

        state.apply(
            path,
            Provider::Antigravity,
            ParsedEvent::ToolFinished,
            3_000,
        );
        assert_eq!(state.selected_presence().unwrap().phase, Phase::Thinking);

        state.apply(
            path,
            Provider::Antigravity,
            ParsedEvent::TerminalCandidate,
            4_000,
        );
        state.expire_terminal_candidates(7_999);
        assert!(state.selected_presence().is_some());
        state.expire_terminal_candidates(8_000);
        assert!(state.selected_presence().is_none());
    }

    #[test]
    fn terminal_candidate_debounces_then_expires() {
        let mut state = ActivityState::default();
        start(&mut state, "one", 1_000);
        state.apply(
            Path::new("one"),
            Provider::Codex,
            ParsedEvent::TerminalCandidate,
            2_000,
        );
        state.expire_terminal_candidates(5_999);
        assert!(state.selected_presence().is_some());
        state.expire_terminal_candidates(6_000);
        assert!(state.selected_presence().is_none());
    }

    #[test]
    fn latest_active_session_wins() {
        let mut state = ActivityState::default();
        start(&mut state, "older", 1_000);
        start(&mut state, "newer", 2_000);
        assert_eq!(state.selected_presence().unwrap().project, "newer");
        state.apply(
            Path::new("older"),
            Provider::Codex,
            ParsedEvent::Thinking { reasoning: None },
            3_000,
        );
        assert_eq!(state.selected_presence().unwrap().project, "older");
    }

    #[test]
    fn stale_incomplete_session_is_not_restored() {
        let mut state = ActivityState::default();
        start(&mut state, "stale", 1_000);
        state.discard_stale_active(61_001, 60_000);
        assert!(state.selected_presence().is_none());
    }

    #[test]
    fn running_tools_prioritized_over_idle_thinking() {
        let mut state = ActivityState::default();
        let path_tools = Path::new("tools");
        let path_thinking = Path::new("thinking");

        state.apply(
            path_tools,
            Provider::Codex,
            ParsedEvent::TaskStarted {
                started_at_ms: 1_000,
            },
            1_000,
        );
        state.apply(
            path_tools,
            Provider::Codex,
            ParsedEvent::ToolStarted {
                activity: crate::events::ToolActivity {
                    label: "Running Rust tests".to_string(),
                    file: None,
                    language: None,
                },
            },
            1_000,
        );

        state.apply(
            path_thinking,
            Provider::Antigravity,
            ParsedEvent::TaskStarted {
                started_at_ms: 2_000,
            },
            2_000,
        );
        state.apply(
            path_thinking,
            Provider::Antigravity,
            ParsedEvent::Thinking { reasoning: None },
            2_000,
        );

        let selected = state.selected_presence().unwrap();
        assert_eq!(selected.provider, Provider::Codex);
        assert_eq!(selected.phase, Phase::RunningTools);
    }

    #[test]
    fn state_machine_tracks_agent_and_reasoning() {
        let mut state = ActivityState::default();
        let path = Path::new("transcript.jsonl");

        state.apply(
            path,
            Provider::Antigravity,
            ParsedEvent::TaskStarted {
                started_at_ms: 1_000,
            },
            1_000,
        );
        state.apply(
            path,
            Provider::Antigravity,
            ParsedEvent::SessionMetadata {
                project: "Discodex".to_string(),
                cwd: env!("CARGO_MANIFEST_DIR").to_string(),
            },
            1_000,
        );
        state.apply(
            path,
            Provider::Antigravity,
            ParsedEvent::AgentDetected {
                agent: "DeepCoder".to_string(),
            },
            1_000,
        );
        state.apply(
            path,
            Provider::Antigravity,
            ParsedEvent::Thinking {
                reasoning: Some("Evaluating Request and Identity".to_string()),
            },
            1_500,
        );

        let presence = state.selected_presence().unwrap();
        assert_eq!(presence.agent.as_deref(), Some("DeepCoder"));
        assert_eq!(
            presence.reasoning.as_deref(),
            Some("Evaluating Request and Identity")
        );
        assert_eq!(presence.phase, Phase::Thinking);
        assert_eq!(presence.activity, "Thinking through changes");
    }

    #[test]
    fn most_recent_provider_activity_is_selected_without_window_focus() {
        let mut state = ActivityState::default();
        let codex_path = Path::new("codex");
        let anti_path = Path::new("antigravity");

        state.apply(
            codex_path,
            Provider::Codex,
            ParsedEvent::TaskStarted {
                started_at_ms: 1_000,
            },
            1_000,
        );
        state.apply(
            anti_path,
            Provider::Antigravity,
            ParsedEvent::TaskStarted {
                started_at_ms: 1_500,
            },
            1_500,
        );

        assert_eq!(
            state.selected_presence().unwrap().provider,
            Provider::Antigravity
        );

        state.apply(
            codex_path,
            Provider::Codex,
            ParsedEvent::Thinking { reasoning: None },
            2_000,
        );
        assert_eq!(state.selected_presence().unwrap().provider, Provider::Codex);
    }

    #[test]
    fn next_stale_deadline_tracks_earliest_stale_expiration() {
        let mut state = ActivityState::default();
        start(&mut state, "one", 1_000);
        start(&mut state, "two", 3_000);

        assert_eq!(state.next_stale_deadline_ms(60_000), Some(61_000));
    }

    #[test]
    fn spawned_subagent_session_is_suppressed_from_presence_live_and_completions() {
        let mut state = ActivityState::default();
        let parent_path = Path::new(
            r"C:\Users\PC\.gemini\antigravity\brain\parent-uuid\.system_generated\logs\transcript.jsonl",
        );
        let worker_path = Path::new(
            r"C:\Users\PC\.gemini\antigravity\brain\worker-uuid-456\.system_generated\logs\transcript.jsonl",
        );

        state.apply(
            parent_path,
            Provider::Antigravity,
            ParsedEvent::TaskStarted {
                started_at_ms: 1_000,
            },
            1_000,
        );
        state.apply(
            parent_path,
            Provider::Antigravity,
            ParsedEvent::SessionMetadata {
                project: "Discodex".to_string(),
                cwd: env!("CARGO_MANIFEST_DIR").to_string(),
            },
            1_000,
        );
        state.apply(
            parent_path,
            Provider::Antigravity,
            ParsedEvent::AgentDetected {
                agent: "DeepCoder".to_string(),
            },
            1_000,
        );
        state.apply(
            parent_path,
            Provider::Antigravity,
            ParsedEvent::SubagentSpawned {
                conversation_id: "worker-uuid-456".to_string(),
                agent: String::new(),
            },
            1_000,
        );

        state.apply(
            worker_path,
            Provider::Antigravity,
            ParsedEvent::Thinking {
                reasoning: Some("Validating requirements".to_string()),
            },
            1_500,
        );
        state.apply(
            worker_path,
            Provider::Antigravity,
            ParsedEvent::ToolStarted {
                activity: crate::events::ToolActivity {
                    label: "Editing files".to_string(),
                    file: Some("main.rs".to_string()),
                    language: Some("Rust".to_string()),
                },
            },
            2_000,
        );
        state.apply(
            worker_path,
            Provider::Antigravity,
            ParsedEvent::Completed,
            3_000,
        );

        // Only the parent session should be active, and the subagent completion must not alert.
        let live = state.all_active_live_agents();
        assert_eq!(live.len(), 1);
        assert_eq!(live[0].project, "Discodex");
        assert!(state.take_completed_live_agents().is_empty());

        let presence = state.selected_presence().unwrap();
        assert_eq!(presence.provider, Provider::Antigravity);
        assert_eq!(presence.project, "Discodex");
        assert_eq!(presence.phase, Phase::Thinking);
        assert!(presence.current_file.is_none());
    }

    #[test]
    fn active_t3_code_session_takes_priority_over_wrapped_harness_and_yields_on_completion() {
        let mut state = ActivityState::default();
        let t3_path = Path::new(r"C:\Users\PC\.t3\userdata\statev2.sqlite#thread-1");
        let codex_path = Path::new(r"C:\Users\PC\.codex\sessions\rollout-1.jsonl");

        state.apply(
            t3_path,
            Provider::T3Code,
            ParsedEvent::SessionMetadata {
                project: "Discodex".to_string(),
                cwd: r"C:\Users\PC\Documents\Discodex".to_string(),
            },
            1_000,
        );
        state.apply(
            t3_path,
            Provider::T3Code,
            ParsedEvent::TaskStarted {
                started_at_ms: 1_000,
            },
            1_000,
        );
        // Child Codex log writes a newer tool event while T3 Code is running.
        state.apply(
            codex_path,
            Provider::Codex,
            ParsedEvent::ToolStarted {
                activity: crate::events::ToolActivity {
                    label: "Running tests".to_string(),
                    file: None,
                    language: None,
                },
            },
            2_000,
        );

        let while_running = state.selected_presence().unwrap();
        assert_eq!(while_running.provider, Provider::T3Code);

        // Once T3 Code completes, any remaining active harness session takes over cleanly.
        state.apply(t3_path, Provider::T3Code, ParsedEvent::Completed, 2_500);
        let after_done = state.selected_presence().unwrap();
        assert_eq!(after_done.provider, Provider::Codex);
    }

    #[test]
    fn t3_code_acp_child_is_hidden_from_live_agents_while_t3_is_active() {
        let mut state = ActivityState::default();
        let t3_path = Path::new("t3#thread-acp");
        let child_path = Path::new("dsh/child-acp/session.v4.jsonl");

        for (path, provider, project) in [
            (t3_path, Provider::T3Code, "Discodex"),
            (child_path, Provider::DeepSeekHarness, "Discodex"),
        ] {
            state.apply(
                path,
                provider,
                ParsedEvent::SessionMetadata {
                    project: project.to_string(),
                    cwd: format!(r"C:\work\{project}"),
                },
                1_000,
            );
            state.apply(
                path,
                provider,
                ParsedEvent::TaskStarted {
                    started_at_ms: 1_000,
                },
                1_000,
            );
        }

        // Concurrent standalone sessions must not be mistaken for children.
        assert_eq!(state.all_active_live_agents().len(), 2);
        state.mark_t3_delegated(child_path);
        let live = state.all_active_live_agents();
        assert_eq!(live.len(), 1);
        assert_eq!(live[0].provider_slug, "t3-code");

        state.apply(
            child_path,
            Provider::DeepSeekHarness,
            ParsedEvent::WaitingForInput {
                activity: "Needs approval".into(),
            },
            2_000,
        );
        assert_eq!(state.all_active_live_agents().len(), 2);
        state.apply(t3_path, Provider::T3Code, ParsedEvent::Completed, 3_000);
        assert_eq!(state.all_active_live_agents().len(), 1);
        state.apply(
            child_path,
            Provider::DeepSeekHarness,
            ParsedEvent::Completed,
            35_000,
        );
        let completed = state.take_completed_live_agents();
        assert_eq!(completed.len(), 1);
        assert_eq!(completed[0].provider_slug, "t3-code");
    }

    #[test]
    fn selected_presences_returns_two_distinct_providers_and_honors_user_priority() {
        let mut state = ActivityState::default();
        let codex_path = Path::new("codex-a");
        let codex_second = Path::new("codex-b");
        let claude_path = Path::new("claude-a");
        let anti_path = Path::new("anti-a");

        state.apply(
            codex_path,
            Provider::Codex,
            ParsedEvent::TaskStarted {
                started_at_ms: 1_000,
            },
            1_000,
        );
        state.apply(
            codex_path,
            Provider::Codex,
            ParsedEvent::ToolStarted {
                activity: crate::events::ToolActivity {
                    label: "Editing files".to_string(),
                    file: None,
                    language: None,
                },
            },
            1_500,
        );
        state.apply(
            codex_second,
            Provider::Codex,
            ParsedEvent::TaskStarted {
                started_at_ms: 1_200,
            },
            1_200,
        );
        state.apply(
            claude_path,
            Provider::ClaudeCode,
            ParsedEvent::TaskStarted {
                started_at_ms: 2_000,
            },
            2_000,
        );
        state.apply(
            anti_path,
            Provider::Antigravity,
            ParsedEvent::TaskStarted {
                started_at_ms: 3_000,
            },
            3_000,
        );

        let auto = state.selected_presences(2, &[], None);
        assert_eq!(
            auto.iter().map(|p| p.provider).collect::<Vec<_>>(),
            vec![Provider::Codex, Provider::Antigravity]
        );

        let custom = state.selected_presences(
            2,
            &[Provider::ClaudeCode, Provider::Antigravity, Provider::Codex],
            None,
        );
        assert_eq!(
            custom.iter().map(|p| p.provider).collect::<Vec<_>>(),
            vec![Provider::ClaudeCode, Provider::Antigravity]
        );

        let foreground = PresenceSnapshot {
            provider: Provider::ChatGpt,
            project: "ChatGPT".to_string(),
            project_stack: None,
            current_file: None,
            current_language: None,
            activity: "Using AI assistant".to_string(),
            phase: Phase::Thinking,
            started_at_ms: 4_000,
            agent: None,
            reasoning: None,
            step_summary: None,
        };
        let fg_prioritized =
            state.selected_presences(2, &[Provider::ChatGpt], Some(foreground.clone()));
        assert_eq!(
            fg_prioritized
                .iter()
                .map(|p| p.provider)
                .collect::<Vec<_>>(),
            vec![Provider::ChatGpt, Provider::Codex]
        );

        // Single rich session + distinct focused app fills both slots automatically.
        let mut single = ActivityState::default();
        single.apply(
            codex_path,
            Provider::Codex,
            ParsedEvent::TaskStarted {
                started_at_ms: 1_000,
            },
            1_000,
        );
        let combined = single.selected_presences(2, &[], Some(foreground));
        assert_eq!(
            combined.iter().map(|p| p.provider).collect::<Vec<_>>(),
            vec![Provider::Codex, Provider::ChatGpt]
        );
    }

    #[test]
    fn explicit_completion_and_back_to_back_run_are_recorded_while_stale_expiry_is_not() {
        let mut state = ActivityState::default();
        let path = Path::new("codex/session-1.jsonl");
        state.apply(
            path,
            Provider::Codex,
            ParsedEvent::TaskStarted {
                started_at_ms: 1_000,
            },
            1_000,
        );
        // Stale expiry must NOT produce a completed run...
        state.discard_stale_active(200_000, 180_000);
        assert!(state.all_active_live_agents().is_empty());
        assert!(state.take_completed_live_agents().is_empty());

        // ...but a subsequent explicit Completed event records the completion ONCE.
        state.apply(path, Provider::Codex, ParsedEvent::Completed, 210_000);
        let late = state.take_completed_live_agents();
        assert_eq!(late.len(), 1);
        assert_eq!(late[0].duration_ms, 209_000);
        // A duplicate Completed event after that is ignored.
        state.apply(path, Provider::Codex, ParsedEvent::Completed, 220_000);
        assert!(state.take_completed_live_agents().is_empty());

        // Start run A, finish run A, and immediately start run B on the same session path.
        state.apply(
            path,
            Provider::Codex,
            ParsedEvent::TaskStarted {
                started_at_ms: 300_000,
            },
            300_000,
        );
        state.apply(path, Provider::Codex, ParsedEvent::Completed, 345_000);
        state.apply(
            path,
            Provider::Codex,
            ParsedEvent::TaskStarted {
                started_at_ms: 346_000,
            },
            346_000,
        );

        let completed = state.take_completed_live_agents();
        assert_eq!(completed.len(), 1);
        assert_eq!(completed[0].duration_ms, 45_000);
        let active = state.all_active_live_agents();
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].started_at_ms, 346_000);
    }

    #[test]
    fn tracks_steps_across_updates_incremental_tasks_and_preserves_on_completion() {
        let mut state = ActivityState::default();
        let path = Path::new("claude/session-1.jsonl");
        state.apply(
            path,
            Provider::ClaudeCode,
            ParsedEvent::TaskStarted {
                started_at_ms: 1_000,
            },
            1_000,
        );
        state.apply(
            path,
            Provider::ClaudeCode,
            ParsedEvent::StepCreated {
                title: "Audit handlers".to_string(),
            },
            1_100,
        );
        state.apply(
            path,
            Provider::ClaudeCode,
            ParsedEvent::StepCreated {
                title: "Fix bugs".to_string(),
            },
            1_200,
        );
        state.apply(
            path,
            Provider::ClaudeCode,
            ParsedEvent::StepStatusChanged {
                task_id: "1".to_string(),
                title: None,
                status: Some(StepStatus::Done),
                deleted: false,
            },
            1_300,
        );
        state.apply(
            path,
            Provider::ClaudeCode,
            ParsedEvent::StepStatusChanged {
                task_id: "2".to_string(),
                title: None,
                status: Some(StepStatus::InProgress),
                deleted: false,
            },
            1_400,
        );

        let presence = state.selected_presence().unwrap();
        assert_eq!(
            presence.step_summary,
            Some(StepSummary {
                done: 1,
                total: 2,
                current: Some("Fix bugs".to_string()),
            })
        );
        let live = state.all_active_live_agents();
        assert_eq!(live[0].steps.len(), 2);
        assert_eq!(live[0].steps[0].status, StepStatus::Done);
        assert_eq!(live[0].steps[1].status, StepStatus::InProgress);

        // Complete run: final steps are preserved on CompletedAgentEntry and cleared on next run.
        state.apply(
            path,
            Provider::ClaudeCode,
            ParsedEvent::StepStatusChanged {
                task_id: "2".to_string(),
                title: None,
                status: Some(StepStatus::Done),
                deleted: false,
            },
            2_000,
        );
        state.apply(path, Provider::ClaudeCode, ParsedEvent::Completed, 2_500);
        let completed = state.take_completed_live_agents();
        assert_eq!(completed.len(), 1);
        assert_eq!(completed[0].steps.len(), 2);
        assert!(
            completed[0]
                .steps
                .iter()
                .all(|s| s.status == StepStatus::Done)
        );

        // Next run starts with empty steps.
        state.apply(
            path,
            Provider::ClaudeCode,
            ParsedEvent::TaskStarted {
                started_at_ms: 3_000,
            },
            3_000,
        );
        assert!(state.selected_presence().unwrap().step_summary.is_none());
        assert!(state.all_active_live_agents()[0].steps.is_empty());
    }

    #[test]
    fn waiting_for_input_ranks_above_running_tools_and_thinking() {
        let mut state = ActivityState::default();
        start(&mut state, "plan_proj", 1_000);
        start(&mut state, "run_proj", 1_100);
        state.apply(
            Path::new("run_proj"),
            Provider::Codex,
            ParsedEvent::ToolStarted {
                activity: ToolActivity {
                    label: "Running Rust tests".to_string(),
                    file: None,
                    language: None,
                },
            },
            1_200,
        );
        start(&mut state, "input_proj", 1_050);
        state.apply(
            Path::new("input_proj"),
            Provider::ClaudeCode,
            ParsedEvent::TrackedToolStarted {
                call_id: "ask-1".to_string(),
                activity: ToolActivity {
                    label: "Waiting for input".to_string(),
                    file: None,
                    language: None,
                },
            },
            1_150,
        );

        let live = state.all_active_live_agents();
        assert_eq!(live.len(), 3);
        assert_eq!(live[0].project, "input_proj");
        assert_eq!(live[0].phase, "Needs input");
        assert_eq!(live[1].project, "run_proj");
        assert_eq!(live[1].phase, "Running tools");
        assert_eq!(live[2].project, "plan_proj");
        assert_eq!(live[2].phase, "Thinking");

        // Completing the interactive question tool returns the session to Thinking.
        state.apply(
            Path::new("input_proj"),
            Provider::ClaudeCode,
            ParsedEvent::TrackedToolFinished {
                call_id: "ask-1".to_string(),
            },
            1_300,
        );
        let after = state.all_active_live_agents();
        assert_eq!(after[0].project, "run_proj");
        assert!(after.iter().all(|entry| entry.phase != "Needs input"));
    }

    #[test]
    fn concurrent_tracked_tool_preserves_waiting_priority_until_question_finishes() {
        let mut state = ActivityState::default();
        let path = Path::new("cline_proj");
        start(&mut state, "cline_proj", 1_000);
        state.apply(
            path,
            Provider::Cline,
            ParsedEvent::TrackedToolStarted {
                call_id: "ask-1".to_string(),
                activity: ToolActivity {
                    label: "Waiting for input".to_string(),
                    file: None,
                    language: None,
                },
            },
            1_100,
        );
        state.apply(
            path,
            Provider::Cline,
            ParsedEvent::TrackedToolStarted {
                call_id: "read-1".to_string(),
                activity: ToolActivity {
                    label: "Reading project files".to_string(),
                    file: Some("main.rs".to_string()),
                    language: Some("Rust".to_string()),
                },
            },
            1_200,
        );
        let live = state.all_active_live_agents();
        assert_eq!(live[0].phase, "Needs input");

        // Finishing the question while read-1 is still active returns to Running tools.
        state.apply(
            path,
            Provider::Cline,
            ParsedEvent::TrackedToolFinished {
                call_id: "ask-1".to_string(),
            },
            1_300,
        );
        let after = state.all_active_live_agents();
        assert_eq!(after[0].phase, "Running tools");
    }

    #[test]
    fn incremental_task_ids_continue_across_turns_and_ignore_deleted_ids() {
        let mut state = ActivityState::default();
        let path = Path::new("claude_tasks");
        start(&mut state, "claude_tasks", 1_000);
        state.apply(
            path,
            Provider::ClaudeCode,
            ParsedEvent::StepCreated {
                title: "Task A".to_string(),
            },
            1_100,
        );
        state.apply(
            path,
            Provider::ClaudeCode,
            ParsedEvent::StepCreated {
                title: "Task B".to_string(),
            },
            1_200,
        );
        // Delete task "1" (Task A); remaining task B has tracked ID "2".
        state.apply(
            path,
            Provider::ClaudeCode,
            ParsedEvent::StepStatusChanged {
                task_id: "1".to_string(),
                title: None,
                status: None,
                deleted: true,
            },
            1_300,
        );
        // Stale update for deleted task "1" must not mutate or delete task B at index 0.
        state.apply(
            path,
            Provider::ClaudeCode,
            ParsedEvent::StepStatusChanged {
                task_id: "1".to_string(),
                title: Some("Clobbered".to_string()),
                status: Some(StepStatus::Failed),
                deleted: false,
            },
            1_400,
        );
        let live = state.all_active_live_agents();
        assert_eq!(live[0].steps.len(), 1);
        assert_eq!(live[0].steps[0].title, "Task B");
        assert_eq!(live[0].steps[0].status, StepStatus::Pending);

        // Update for surviving task "2" still updates Task B.
        state.apply(
            path,
            Provider::ClaudeCode,
            ParsedEvent::StepStatusChanged {
                task_id: "2".to_string(),
                title: None,
                status: Some(StepStatus::Done),
                deleted: false,
            },
            1_500,
        );
        assert_eq!(
            state.all_active_live_agents()[0].steps[0].status,
            StepStatus::Done
        );

        // Next turn keeps next_task_id incrementing ("3"), so native ID "3" matches.
        state.apply(
            path,
            Provider::ClaudeCode,
            ParsedEvent::TaskStarted {
                started_at_ms: 2_000,
            },
            2_000,
        );
        state.apply(
            path,
            Provider::ClaudeCode,
            ParsedEvent::StepCreated {
                title: "Task C".to_string(),
            },
            2_100,
        );
        state.apply(
            path,
            Provider::ClaudeCode,
            ParsedEvent::StepStatusChanged {
                task_id: "3".to_string(),
                title: None,
                status: Some(StepStatus::InProgress),
                deleted: false,
            },
            2_200,
        );
        let next_turn = state.all_active_live_agents();
        assert_eq!(next_turn[0].steps.len(), 1);
        assert_eq!(next_turn[0].steps[0].title, "Task C");
        assert_eq!(next_turn[0].steps[0].status, StepStatus::InProgress);
    }

    #[test]
    fn passive_waiting_phase_ranks_below_active_work_and_ends_without_completion() {
        let mut state = ActivityState::default();
        let watch_path = Path::new("t3#thread-watch");
        let work_path = Path::new("t3#thread-work");

        state.apply(
            watch_path,
            Provider::T3Code,
            ParsedEvent::SessionMetadata {
                project: "Discodex".to_string(),
                cwd: "C:\\work\\Discodex".to_string(),
            },
            1_000,
        );
        state.apply(
            watch_path,
            Provider::T3Code,
            ParsedEvent::Waiting {
                activity: "Watching PR #16".to_string(),
                started_at_ms: Some(900),
            },
            1_000,
        );

        let presence = state.selected_presence().expect("waiting presence");
        assert_eq!(presence.phase, Phase::Waiting);
        assert_eq!(presence.activity, "Watching PR #16");
        assert_eq!(presence.started_at_ms, 900);

        // An actively thinking thread outranks a passive waiting thread.
        state.apply(
            work_path,
            Provider::T3Code,
            ParsedEvent::SessionMetadata {
                project: "Discodex".to_string(),
                cwd: "C:\\work\\Discodex".to_string(),
            },
            1_100,
        );
        state.apply(
            work_path,
            Provider::T3Code,
            ParsedEvent::TaskStarted {
                started_at_ms: 1_100,
            },
            1_100,
        );
        let live = state.all_active_live_agents();
        assert_eq!(live.len(), 2);
        assert_eq!(live[0].phase, "Thinking");
        assert_eq!(live[1].phase, "Waiting");
        assert_eq!(state.selected_presence().unwrap().phase, Phase::Thinking);

        // Ending the passive wait removes it without recording a completed run.
        state.apply(watch_path, Provider::T3Code, ParsedEvent::WaitEnded, 2_000);
        let live_after = state.all_active_live_agents();
        assert_eq!(live_after.len(), 1);
        assert_eq!(live_after[0].phase, "Thinking");
        assert!(state.take_completed_live_agents().is_empty());
    }

    #[test]
    fn antigravity_background_tasks_hold_session_in_waiting_across_turn_end_and_3m_timeout() {
        let mut state = ActivityState::default();
        let path = Path::new("agy/transcript.jsonl");
        state.apply(
            path,
            Provider::Antigravity,
            ParsedEvent::TaskStarted {
                started_at_ms: 1_000,
            },
            1_000,
        );
        state.apply(
            path,
            Provider::Antigravity,
            ParsedEvent::BackgroundTaskStarted {
                task_id: "conv-1/task-94".to_string(),
                activity: "Waiting on background task".to_string(),
            },
            2_000,
        );
        // Ending the turn while a background task is active enters Phase::Waiting
        // instead of expiring in 4 seconds as Completed.
        state.apply(
            path,
            Provider::Antigravity,
            ParsedEvent::TerminalCandidate,
            3_000,
        );
        state.expire_terminal_candidates(10_000);
        let presence = state.selected_presence().expect("still waiting");
        assert_eq!(presence.phase, Phase::Waiting);
        assert_eq!(presence.activity, "Waiting on background task");
        assert!(state.take_completed_live_agents().is_empty());

        // Stays alive past the normal 3-minute timeout while waiting (up to 30m).
        state.discard_stale_active(3_000 + 300_000, 180_000);
        assert_eq!(state.selected_presence().unwrap().phase, Phase::Waiting);

        // Background task finishes and wakes agent to Thinking; subsequent turn end completes.
        state.apply(
            path,
            Provider::Antigravity,
            ParsedEvent::BackgroundTaskFinished {
                task_id: "conv-1/task-94".to_string(),
            },
            310_000,
        );
        state.apply(
            path,
            Provider::Antigravity,
            ParsedEvent::Thinking { reasoning: None },
            310_000,
        );
        assert_eq!(state.selected_presence().unwrap().phase, Phase::Thinking);

        state.apply(
            path,
            Provider::Antigravity,
            ParsedEvent::TerminalCandidate,
            315_000,
        );
        state.expire_terminal_candidates(319_000);
        assert!(state.selected_presence().is_none());
        assert_eq!(state.take_completed_live_agents().len(), 1);
    }

    #[test]
    fn daemon_background_task_does_not_block_normal_turn_completion() {
        let mut state = ActivityState::default();
        let path = Path::new("agy/daemon.jsonl");
        state.apply(
            path,
            Provider::Antigravity,
            ParsedEvent::TaskStarted {
                started_at_ms: 1_000,
            },
            1_000,
        );
        state.apply(
            path,
            Provider::Antigravity,
            ParsedEvent::DaemonToolStarted,
            1_500,
        );
        state.apply(
            path,
            Provider::Antigravity,
            ParsedEvent::BackgroundTaskStarted {
                task_id: "conv-1/task-daemon".to_string(),
                activity: "Waiting on background task".to_string(),
            },
            2_000,
        );
        state.apply(
            path,
            Provider::Antigravity,
            ParsedEvent::TerminalCandidate,
            3_000,
        );
        state.expire_terminal_candidates(7_000);
        assert!(state.selected_presence().is_none());
        assert_eq!(state.take_completed_live_agents().len(), 1);
    }

    #[test]
    fn failed_daemon_launch_does_not_swallow_later_background_timer() {
        let mut state = ActivityState::default();
        let path = Path::new("agy/daemon-fail.jsonl");
        state.apply(
            path,
            Provider::Antigravity,
            ParsedEvent::TaskStarted {
                started_at_ms: 1_000,
            },
            1_000,
        );
        // Daemon launch fails (GENERIC ERROR -> ToolFinished) before spawning a background task.
        state.apply(
            path,
            Provider::Antigravity,
            ParsedEvent::DaemonToolStarted,
            1_500,
        );
        state.apply(
            path,
            Provider::Antigravity,
            ParsedEvent::ToolFinished,
            1_600,
        );
        // Later timer in the same turn must still be tracked and hold Waiting across turn end.
        state.apply(
            path,
            Provider::Antigravity,
            ParsedEvent::BackgroundTaskStarted {
                task_id: "conv-1/task-timer".to_string(),
                activity: "Waiting on timer".to_string(),
            },
            2_000,
        );
        state.apply(
            path,
            Provider::Antigravity,
            ParsedEvent::TerminalCandidate,
            3_000,
        );
        state.expire_terminal_candidates(10_000);
        let presence = state.selected_presence().expect("timer wait preserved");
        assert_eq!(presence.phase, Phase::Waiting);
        assert_eq!(presence.activity, "Waiting on timer");
    }

    #[test]
    fn stale_expiry_clears_active_tools_preventing_zombie_tool_after_late_result() {
        let mut state = ActivityState::default();
        let path = Path::new("dsh/session.v4.jsonl.zstd");
        state.apply(
            path,
            Provider::DeepSeekHarness,
            ParsedEvent::TaskStarted {
                started_at_ms: 1_000,
            },
            1_000,
        );
        state.apply(
            path,
            Provider::DeepSeekHarness,
            ParsedEvent::TrackedToolStarted {
                call_id: "long-cmd".to_string(),
                activity: ToolActivity {
                    label: "Running command".to_string(),
                    file: None,
                    language: None,
                },
            },
            2_000,
        );
        // Normal RunningTools expires after 180s.
        state.discard_stale_active(200_000, 180_000);
        assert!(state.selected_presence().is_none());

        // Late tool/result arrives while inactive, followed by a new step and tool.
        state.apply(
            path,
            Provider::DeepSeekHarness,
            ParsedEvent::TrackedToolFinished {
                call_id: "long-cmd".to_string(),
            },
            240_000,
        );
        state.apply(
            path,
            Provider::DeepSeekHarness,
            ParsedEvent::Thinking { reasoning: None },
            240_100,
        );
        state.apply(
            path,
            Provider::DeepSeekHarness,
            ParsedEvent::TrackedToolStarted {
                call_id: "pwsh-2".to_string(),
                activity: ToolActivity {
                    label: "Running command".to_string(),
                    file: None,
                    language: None,
                },
            },
            241_000,
        );
        state.apply(
            path,
            Provider::DeepSeekHarness,
            ParsedEvent::TrackedToolFinished {
                call_id: "pwsh-2".to_string(),
            },
            242_000,
        );
        // Must return cleanly to Thinking, never reviving the expired "long-cmd".
        let snap = state.selected_presence().unwrap();
        assert_eq!(snap.phase, Phase::Thinking);
        assert_eq!(snap.activity, "Reviewing tool results");
    }

    #[test]
    fn deepseek_approval_and_passive_job_waits_preserve_priority_and_extended_timeout() {
        let mut state = ActivityState::default();
        let path = Path::new("dsh/session.v4.jsonl.zstd");
        state.apply(
            path,
            Provider::DeepSeekHarness,
            ParsedEvent::TaskStarted {
                started_at_ms: 1_000,
            },
            1_000,
        );
        // Start pwsh, then approval requested on top of it.
        state.apply(
            path,
            Provider::DeepSeekHarness,
            ParsedEvent::TrackedToolStarted {
                call_id: "c1".to_string(),
                activity: ToolActivity {
                    label: "Running command".to_string(),
                    file: None,
                    language: None,
                },
            },
            2_000,
        );
        state.apply(
            path,
            Provider::DeepSeekHarness,
            ParsedEvent::TrackedToolStarted {
                call_id: "approval:a1".to_string(),
                activity: ToolActivity {
                    label: "Needs approval".to_string(),
                    file: None,
                    language: None,
                },
            },
            2_100,
        );
        // WaitingForInput stays alive past 180s (e.g., user steps away for 5 minutes).
        state.discard_stale_active(302_100, 180_000);
        let snap = state.selected_presence().expect("approval wait preserved");
        assert_eq!(snap.phase, Phase::WaitingForInput);
        assert_eq!(snap.activity, "Needs approval");

        // Approval decided -> restores underlying Running command.
        state.apply(
            path,
            Provider::DeepSeekHarness,
            ParsedEvent::TrackedToolFinished {
                call_id: "approval:a1".to_string(),
            },
            303_000,
        );
        let snap = state.selected_presence().unwrap();
        assert_eq!(snap.phase, Phase::RunningTools);
        assert_eq!(snap.activity, "Running command");

        // Finish pwsh, start waiting job_output -> passive Waiting phase survives 4+ minutes.
        state.apply(
            path,
            Provider::DeepSeekHarness,
            ParsedEvent::TrackedToolFinished {
                call_id: "c1".to_string(),
            },
            304_000,
        );
        state.apply(
            path,
            Provider::DeepSeekHarness,
            ParsedEvent::TrackedToolStarted {
                call_id: "job-1".to_string(),
                activity: ToolActivity {
                    label: "Waiting on background job".to_string(),
                    file: None,
                    language: None,
                },
            },
            305_000,
        );
        state.discard_stale_active(550_000, 180_000);
        let snap = state.selected_presence().expect("job wait preserved");
        assert_eq!(snap.phase, Phase::Waiting);
        assert_eq!(snap.activity, "Waiting on background job");
    }

    #[test]
    fn deepseek_subagent_is_suppressed_even_if_child_started_before_spawn_event() {
        let mut state = ActivityState::default();
        let parent = Path::new("dsh/session-parent/session.v4.jsonl.zstd");
        let child = Path::new("dsh/01b77326-0c11-464e-852a-d3125168702e/session.v4.jsonl.zstd");
        // Child emits an event before the parent's SubagentSpawned arrives.
        state.apply(
            child,
            Provider::DeepSeekHarness,
            ParsedEvent::TaskStarted {
                started_at_ms: 1_000,
            },
            1_000,
        );
        assert_eq!(state.all_active_live_agents().len(), 1);

        state.apply(
            parent,
            Provider::DeepSeekHarness,
            ParsedEvent::SessionMetadata {
                project: "Discodex".to_string(),
                cwd: env!("CARGO_MANIFEST_DIR").to_string(),
            },
            1_200,
        );
        state.apply(
            parent,
            Provider::DeepSeekHarness,
            ParsedEvent::SubagentSpawned {
                conversation_id: "01b77326-0c11-464e-852a-d3125168702e".to_string(),
                agent: String::new(),
            },
            1_500,
        );
        // Existing child session is pruned without recording a completion, and future events are ignored.
        assert!(state.selected_presence().is_none());
        assert!(state.take_completed_live_agents().is_empty());

        state.apply(
            child,
            Provider::DeepSeekHarness,
            ParsedEvent::Completed,
            2_000,
        );
        assert!(state.selected_presence().is_none());
        assert!(state.take_completed_live_agents().is_empty());
    }

    #[test]
    fn deepseek_parent_after_subagent_work_is_silent_but_normal_parent_completion_alerts() {
        let normal_path = Path::new("dsh/session-normal/session.v4.jsonl.zstd");
        let subagent_path = Path::new("dsh/session-with-subagent/session.v4.jsonl.zstd");

        let mut normal = ActivityState::default();
        normal.apply(
            normal_path,
            Provider::DeepSeekHarness,
            ParsedEvent::TaskStarted {
                started_at_ms: 1_000,
            },
            1_000,
        );
        normal.apply(
            normal_path,
            Provider::DeepSeekHarness,
            ParsedEvent::Completed,
            35_000,
        );
        assert_eq!(normal.take_completed_live_agents().len(), 1);

        let mut with_subagent = ActivityState::default();
        with_subagent.apply(
            subagent_path,
            Provider::DeepSeekHarness,
            ParsedEvent::TaskStarted {
                started_at_ms: 1_000,
            },
            1_000,
        );
        with_subagent.apply(
            subagent_path,
            Provider::DeepSeekHarness,
            ParsedEvent::SubagentSpawned {
                conversation_id: "child-session".to_string(),
                agent: String::new(),
            },
            2_000,
        );
        with_subagent.apply(
            subagent_path,
            Provider::DeepSeekHarness,
            ParsedEvent::Completed,
            35_000,
        );
        assert!(with_subagent.take_completed_live_agents().is_empty());
    }

    #[test]
    fn step_advance_progresses_in_progress_and_remove_session_clears_ghost() {
        let mut state = ActivityState::default();
        let path = Path::new("claude/session-1.jsonl");
        state.apply(
            path,
            Provider::ClaudeCode,
            ParsedEvent::StepsUpdated {
                steps: vec![
                    StepItem {
                        title: "Step A".to_string(),
                        status: StepStatus::InProgress,
                    },
                    StepItem {
                        title: "Step B".to_string(),
                        status: StepStatus::Pending,
                    },
                    StepItem {
                        title: "Step C".to_string(),
                        status: StepStatus::Pending,
                    },
                ],
            },
            1_000,
        );
        state.apply(path, Provider::ClaudeCode, ParsedEvent::StepAdvance, 2_000);
        let live = state.all_active_live_agents();
        assert_eq!(live.len(), 1);
        assert_eq!(live[0].steps[0].status, StepStatus::Done);
        assert_eq!(live[0].steps[1].status, StepStatus::InProgress);
        assert_eq!(live[0].steps[2].status, StepStatus::Pending);

        state.apply(path, Provider::ClaudeCode, ParsedEvent::StepAdvance, 3_000);
        state.apply(path, Provider::ClaudeCode, ParsedEvent::StepAdvance, 4_000);
        let live = state.all_active_live_agents();
        assert!(live[0].steps.iter().all(|s| s.status == StepStatus::Done));

        state.remove_session(path);
        assert!(state.all_active_live_agents().is_empty());
        assert!(state.take_completed_live_agents().is_empty());
    }
}
