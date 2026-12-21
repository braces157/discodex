#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(not(windows))]
compile_error!("Discodex currently supports Windows only.");

mod appearance;
mod cli_stats;
mod config;
mod dashboard;
mod diagnostics;
mod discord;
mod events;
mod foreground;
mod hud_pet;
mod hud_sensor;
mod ingestion;
mod instance;
mod live_agents;
mod provider;
mod scheduling;
mod sources;
mod state;
mod tray;
mod usage;
mod usage_cache;
mod watcher;

use std::{
    collections::HashMap,
    ops::ControlFlow,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{SystemTime, UNIX_EPOCH},
};

use config::AppConfig;
use discord::{DiscordPublisher, PresenceSnapshot};
use ingestion::Ingestion;
use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use provider::{Provider, SessionSource};
use scheduling::{SESSION_ACTIVE_TIMEOUT_MS, Schedule};
use state::ActivityState;
use tray::TrayStatus;

#[derive(Debug)]
enum WorkerEvent {
    Paths(Vec<PathBuf>),
    ToggleEnabled,
    ToggleDualPresence,
    ToggleTopHud,
    Resume,
    SetTheme(&'static appearance::Theme),
    SetHudPet(&'static str),
    ToggleForegroundDetection,
    ToggleStartup,
    ToggleReasoning,
    ToggleProjectNames,
    ToggleFileNames,
    OpenDiagnostics,
    TestPresence,
    OpenConfig,
    Exit,
}

pub(crate) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(i64::MAX as u128) as i64
}

fn log_line(msg: &str) {
    if let Ok(appdata) = std::env::var("APPDATA") {
        let path = std::path::PathBuf::from(appdata)
            .join("Discodex")
            .join("discodex.log");
        use std::io::Write;
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(meta) = std::fs::metadata(&path)
            && meta.len() > 500_000
        {
            let _ = std::fs::remove_file(&path);
        }
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            // One append per record so the tray and its HUD don't interleave timestamps.
            let line = format!("[{}] [pid={}] {msg}\n", now_ms(), std::process::id());
            let _ = f.write_all(line.as_bytes());
        }
    }
}

fn main() -> std::process::ExitCode {
    std::panic::set_hook(Box::new(|info| {
        log_line(&format!("PANIC OCCURRED: {:?}", info));
    }));
    log_line("main() started");
    let code = match run() {
        Ok(code) => code,
        Err(error) => {
            log_line(&format!("run() error: {error}"));
            let message = format!("Discodex could not start:\n\n{error}\0");
            let wide: Vec<u16> = message.encode_utf16().collect();
            let title: Vec<u16> = "Discodex\0".encode_utf16().collect();
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::MessageBoxW(
                    None,
                    windows::core::PCWSTR(wide.as_ptr()),
                    windows::core::PCWSTR(title.as_ptr()),
                    windows::Win32::UI::WindowsAndMessaging::MB_ICONERROR,
                );
            }
            std::process::ExitCode::FAILURE
        }
    };
    log_line("main() finished");
    code
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CliAction {
    Run { replace: bool },
    Recover,
    Quit,
    Usage,
    Hud { peek: bool },
    Stats(cli_stats::StatsCliOptions),
    Diagnostics,
}

fn parse_cli_action<I, S>(args: I) -> CliAction
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let items: Vec<String> = args.into_iter().map(|s| s.as_ref().to_owned()).collect();
    let has_json = items.iter().any(|a| a == "--json");
    let has_stats = items.iter().any(|a| a == "--stats");
    let mut period = usage::UsagePeriod::Week;
    let mut iter = items.iter();
    while let Some(arg) = iter.next() {
        if arg == "--period"
            && let Some(val) = iter.next()
            && let Some(parsed) = cli_stats::parse_period_arg(val)
        {
            period = parsed;
        } else if let Some(val) = arg.strip_prefix("--period=")
            && let Some(parsed) = cli_stats::parse_period_arg(val)
        {
            period = parsed;
        }
    }

    if has_stats || has_json {
        let target = if items.iter().any(|a| a == "--live") {
            cli_stats::StatsTarget::Live
        } else if items.iter().any(|a| a == "--projects") {
            cli_stats::StatsTarget::Projects
        } else if items.iter().any(|a| a == "--sessions") {
            cli_stats::StatsTarget::Sessions
        } else {
            cli_stats::StatsTarget::Overview
        };
        return CliAction::Stats(cli_stats::StatsCliOptions {
            target,
            period,
            json: has_json,
        });
    }

    let mut replace = false;
    let mut quit = false;
    let mut hud = false;
    let mut peek = false;
    for arg in &items {
        match arg.as_str() {
            "--usage" | "--presence" | "--projects" | "--sessions" | "--live" | "--budgets"
            | "--workbench" => return CliAction::Usage,
            "--hud" => hud = true,
            "--peek" => peek = true,
            "--diagnostics" => return CliAction::Diagnostics,
            "--recover" => return CliAction::Recover,
            "--quit" | "--stop" => quit = true,
            "--replace" | "--restart" => replace = true,
            _ => {}
        }
    }
    if hud {
        CliAction::Hud { peek }
    } else if quit {
        CliAction::Quit
    } else {
        CliAction::Run { replace }
    }
}

fn acquire_single_instance(
    replace: bool,
) -> Result<Option<instance::SingleInstance>, Box<dyn std::error::Error>> {
    if replace {
        let outcome = tray::request_running_instance_exit(std::time::Duration::from_secs(5));
        log_line(&format!("replace requested existing exit: {outcome:?}"));
    }

    for attempt in 0..=20 {
        if let Some(guard) = instance::SingleInstance::acquire()
            .map_err(|error| format!("Could not acquire the single-instance mutex: {error}"))?
        {
            return Ok(Some(guard));
        }
        if !replace || attempt == 20 {
            return Ok(None);
        }
        if attempt == 1 || attempt == 5 {
            let _ = tray::request_running_instance_exit(std::time::Duration::from_millis(500));
        }
        thread::sleep(std::time::Duration::from_millis(100));
    }

    Ok(None)
}

fn attach_parent_console() {
    use windows::Win32::System::Console::{
        ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_OUTPUT_HANDLE,
    };
    unsafe {
        if GetStdHandle(STD_OUTPUT_HANDLE).is_err() {
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

fn run() -> Result<std::process::ExitCode, Box<dyn std::error::Error>> {
    let action = parse_cli_action(std::env::args().skip(1));
    match action {
        CliAction::Recover => {
            // A clean exit removes the per-session PID file. Only recover a lost
            // tray, never undo Exit, a disabled startup entry, or a new install.
            if instance::is_running()
                || instance::read_tray_pid().is_none()
                || !config::startup_matches_current_exe()
                || !AppConfig::path()
                    .ok()
                    .and_then(|p| AppConfig::load(&p).ok())
                    .is_some_and(|config| config.start_with_windows)
            {
                return Ok(std::process::ExitCode::SUCCESS);
            }
            log_line("wake recovery: previous tray disappeared without a clean exit");
        }
        CliAction::Usage => {
            dashboard::run_standalone()?;
            return Ok(std::process::ExitCode::SUCCESS);
        }
        CliAction::Hud { peek } => {
            dashboard::run_hud(peek)?;
            return Ok(std::process::ExitCode::SUCCESS);
        }
        CliAction::Stats(opts) => {
            attach_parent_console();
            let output = cli_stats::run_stats_cli(opts)?;
            print!("{output}");
            if !output.ends_with('\n') {
                println!();
            }
            return Ok(std::process::ExitCode::SUCCESS);
        }
        CliAction::Diagnostics => {
            attach_parent_console();
            let path = AppConfig::path()?;
            let config = if path.exists() {
                AppConfig::load(&path)?
            } else {
                AppConfig::default()
            };
            let mut ingestion = Ingestion::new(provider::session_sources());
            let mut activity = ActivityState::default();
            ingestion.bootstrap(&mut activity);
            let report = diagnostics::DiagnosticSnapshot {
                ingestion: &ingestion,
                activity: &activity,
                config: &config,
                focused: if config.foreground_detection {
                    foreground::active_provider()
                } else {
                    None
                },
                discord: "Not probed. Standalone diagnostics do not connect to Discord; use tray Diagnostics for the running connection",
                watches: &HashMap::new(),
            }
            .render();
            println!("{report}");
            return Ok(std::process::ExitCode::SUCCESS);
        }
        CliAction::Quit => {
            log_line("quit requested via CLI");
            let outcome = tray::request_running_instance_exit(std::time::Duration::from_secs(5));
            log_line(&format!("quit request completed: outcome={outcome:?}"));
            return Ok(match outcome {
                instance::QuitOutcome::NotRunning | instance::QuitOutcome::Stopped => {
                    std::process::ExitCode::SUCCESS
                }
                instance::QuitOutcome::TimedOut => std::process::ExitCode::FAILURE,
            });
        }
        CliAction::Run { .. } => {}
    }

    let replace = matches!(action, CliAction::Run { replace: true });
    log_line("run() started, acquiring single instance...");
    let Some(_single_instance) = acquire_single_instance(replace)? else {
        log_line("single instance mutex already locked! exiting.");
        return Ok(std::process::ExitCode::SUCCESS);
    };
    log_line("single instance acquired.");

    let (config, config_path) = AppConfig::load_or_create().map_err(|error| {
        format!("Could not load or create %APPDATA%\\Discodex\\config.toml: {error}")
    })?;
    log_line(&format!("config loaded from {:?}", config_path));
    sync_start_with_windows(config.start_with_windows);

    let session_sources = provider::session_sources();
    let (rates_path, cache_path) = usage_cache::paths_from_config(&config_path);
    let usage_preloader = match usage_cache::UsagePreloader::start(
        session_sources.clone(),
        rates_path.clone(),
        cache_path,
    ) {
        Ok(preloader) => {
            usage_cache::register_local_preloader(preloader.handle());
            Some(preloader)
        }
        Err(error) => {
            log_line(&format!("Could not start usage preloader: {error}"));
            None
        }
    };
    let preloader_handle = usage_preloader
        .as_ref()
        .map(usage_cache::UsagePreloader::handle);

    let status = Arc::new(Mutex::new(TrayStatus {
        enabled: config.enabled,
        foreground_detection: config.foreground_detection,
        dual_presence: config.dual_presence,
        hud_enabled: config.hud.enabled,
        theme: config.theme(),
        hud_pet: config.hud.pet_choice(),
        start_with_windows: config.start_with_windows,
        privacy: config.privacy.clone(),
        text: "Starting...".to_string(),
    }));

    let (tx, rx) = mpsc::channel::<WorkerEvent>();
    let worker_status = Arc::clone(&status);
    let worker_tx = tx.clone();
    let worker = thread::spawn(move || {
        log_line("worker_loop started");
        let worker = Worker::new(
            config,
            config_path,
            rates_path,
            session_sources,
            preloader_handle,
        );
        worker.run(rx, worker_tx, worker_status);
        log_line("worker_loop exited");
    });

    log_line("starting tray::run...");
    let res = tray::run(tx, status, _single_instance.quit_event_handle());
    log_line(&format!("tray::run returned: {:?}", res));
    usage_cache::clear_local_preloader();
    drop(usage_preloader);
    let exit_action =
        res.map_err(|error| format!("Could not create the notification-area tray: {error}"))?;

    let _ = worker.join();
    drop(_single_instance);

    if exit_action == tray::TrayExitAction::Restart
        && let Ok(exe) = std::env::current_exe()
    {
        log_line("spawning restarted instance...");
        if let Err(error) = std::process::Command::new(exe).arg("--replace").spawn() {
            log_line(&format!("could not spawn restarted instance: {error}"));
        }
    }
    Ok(std::process::ExitCode::SUCCESS)
}

fn sync_start_with_windows(enabled: bool) {
    if let Err(error) = config::set_start_with_windows(enabled) {
        log_line(&format!(
            "Could not update Start with Windows (enabled={enabled}); continuing without changing the startup entry: {error}"
        ));
    }
}

struct Watches {
    watcher: Option<RecommendedWatcher>,
    status: HashMap<PathBuf, Result<(), String>>,
    pending_usage: Vec<PathBuf>,
}

impl Watches {
    fn start(tx: mpsc::Sender<WorkerEvent>, config_path: &Path, ingestion: &mut Ingestion) -> Self {
        let watcher = RecommendedWatcher::new(
            move |result: notify::Result<notify::Event>| {
                if let Ok(event) = result
                    && !event.paths.is_empty()
                {
                    let _ = tx.send(WorkerEvent::Paths(event.paths));
                }
            },
            notify::Config::default(),
        )
        .ok();

        let mut watches = Self {
            watcher,
            status: HashMap::new(),
            pending_usage: usage::extra_usage_watch_roots(ingestion.sources()),
        };
        if watches.watcher.is_none() {
            for source in ingestion.sources() {
                watches.status.insert(
                    source.root.clone(),
                    Err("Filesystem watcher unavailable".to_string()),
                );
            }
            return watches;
        }
        watches.register_roots(ingestion, false);
        if let (Some(watcher), Some(parent)) = (&mut watches.watcher, config_path.parent()) {
            let _ = watcher.watch(parent, RecursiveMode::NonRecursive);
        }
        watches
    }

    fn register_roots(&mut self, ingestion: &mut Ingestion, retry: bool) {
        let Some(watcher) = &mut self.watcher else {
            return;
        };
        let mut newly_watched = Vec::new();
        for source in ingestion.sources() {
            // Recursive watches would include Aider working trees and T3's browser caches.
            if matches!(source.provider, Provider::Aider | Provider::T3Code)
                || !source.root.exists()
                || (retry && matches!(self.status.get(&source.root), Some(Ok(()))))
            {
                continue;
            }
            let result = watcher
                .watch(&source.root, RecursiveMode::Recursive)
                .map_err(|_| "Could not subscribe to filesystem changes".to_string());
            if result.is_ok() {
                newly_watched.push(source.root.clone());
            }
            self.status.insert(source.root.clone(), result);
        }
        for root in newly_watched {
            ingestion.mark_watched_root(&root);
        }
        self.pending_usage.retain(|root| {
            !root.exists() || watcher.watch(root, RecursiveMode::Recursive).is_err()
        });
    }
}

struct Worker {
    config: AppConfig,
    config_path: PathBuf,
    rates_path: PathBuf,
    usage_preloader: Option<usage_cache::UsagePreloaderHandle>,
    activity: ActivityState,
    ingestion: Ingestion,
    schedule: Schedule,
    live_path: PathBuf,
    live_tracker: live_agents::LiveAgentTracker,
    effective_application_ids: Vec<String>,
    publisher: DiscordPublisher,
}

impl Worker {
    fn new(
        config: AppConfig,
        config_path: PathBuf,
        rates_path: PathBuf,
        session_sources: Vec<SessionSource>,
        usage_preloader: Option<usage_cache::UsagePreloaderHandle>,
    ) -> Self {
        let live_path = live_agents::live_snapshot_path(&config_path);
        let effective_application_ids = config.effective_discord_application_ids();
        Self {
            config,
            config_path,
            rates_path,
            usage_preloader,
            activity: ActivityState::default(),
            live_tracker: live_agents::LiveAgentTracker::from_existing(&live_path),
            live_path,
            schedule: Schedule::new(&session_sources),
            ingestion: Ingestion::new(session_sources),
            publisher: DiscordPublisher::new(effective_application_ids.clone()),
            effective_application_ids,
        }
    }

    fn bootstrap(&mut self) {
        self.ingestion.bootstrap(&mut self.activity);
        let startup_now = now_ms();
        self.activity.expire_terminal_candidates(startup_now);
        self.activity
            .discard_stale_active(startup_now, SESSION_ACTIVE_TIMEOUT_MS);
        let mut historical_completed: Vec<_> = self
            .activity
            .take_completed_live_agents()
            .into_iter()
            .filter(|entry| {
                entry.provider_slug != Provider::T3Code.logo_slug() && entry.duration_ms > 0
            })
            .collect();
        for source in self.ingestion.sources() {
            if source.provider == Provider::T3Code {
                historical_completed
                    .extend(sources::t3_code::recent_completed_runs(&source.root, 12));
            }
        }
        self.live_tracker
            .seed_history(historical_completed, &self.config.privacy);
        self.activity.clear_bootstrap_completion_state();
        log_line(&format!(
            "read historical logs. Initial presence: {:?}",
            self.activity
                .selected_presences(
                    self.publisher.slot_count().max(1),
                    &self.config.priority_providers(),
                    None,
                )
                .into_iter()
                .map(|snapshot| snapshot.redacted(&self.config.privacy))
                .collect::<Vec<_>>()
        ));
    }

    fn run(
        mut self,
        rx: mpsc::Receiver<WorkerEvent>,
        tx: mpsc::Sender<WorkerEvent>,
        status: Arc<Mutex<TrayStatus>>,
    ) {
        self.bootstrap();
        let mut watches = Watches::start(tx.clone(), &self.config_path, &mut self.ingestion);
        let mut last_desired = Vec::new();
        let hud_sensor = hud_sensor::HudSensor::start(&self.config.hud);

        loop {
            let now = now_ms();
            self.poll_activity(now, &mut watches);
            let desired = self.desired_presences();
            let changed = desired != last_desired;
            if changed {
                log_line(&format!("desired presence changed: {:?}", desired));
                last_desired = desired;
            }
            self.sync_live_agents(now, &hud_sensor);
            self.publish(now, &last_desired, changed);
            update_status(
                &status,
                &self.config,
                &self.effective_application_ids,
                &self.publisher,
                &last_desired,
            );

            let timeout = self.schedule.timeout(
                now,
                &self.activity,
                !last_desired.is_empty(),
                self.publisher.all_needed_connected(last_desired.len()),
                self.publisher.next_flush_deadline_ms(),
            );
            let received = match timeout {
                Some(duration) => rx.recv_timeout(duration),
                None => rx.recv().map_err(mpsc::RecvTimeoutError::from),
            };
            let event = match received {
                Ok(event) => event,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            };
            if self.handle_event(event, &hud_sensor, &watches).is_break() {
                break;
            }
        }

        let _ = live_agents::save_live_snapshot(
            &self.live_path,
            &self.live_tracker.cleared_snapshot(now_ms()),
        );
        self.publisher.clear_all(&self.config.privacy);
    }

    fn poll_activity(&mut self, now: i64, watches: &mut Watches) {
        let due = self.schedule.due(now, self.config.foreground_detection);
        if due.stores {
            self.ingestion.poll_stores(&mut self.activity);
        }
        if due.aider {
            self.ingestion.poll_aider(&mut self.activity);
        }

        watches.register_roots(&mut self.ingestion, true);
        // A deleted session must not become a completion when its deadline is due.
        self.ingestion
            .prune_deleted_log_sessions(&mut self.activity);
        self.activity.expire_terminal_candidates(now);
        self.activity
            .discard_stale_active(now, SESSION_ACTIVE_TIMEOUT_MS);
    }

    fn desired_presences(&self) -> Vec<PresenceSnapshot> {
        if !self.config.enabled {
            return Vec::new();
        }
        let max_slots = self.publisher.slot_count().max(1);
        let priority = self.config.priority_providers();
        if let Some(started_at_ms) = self.schedule.test_started_at_ms() {
            build_test_presences(started_at_ms, max_slots, &priority)
        } else {
            self.activity.selected_presences(
                max_slots,
                &priority,
                self.schedule.foreground_presence(),
            )
        }
        .into_iter()
        .map(|snapshot| snapshot.redacted(&self.config.privacy))
        .collect()
    }

    fn sync_live_agents(&mut self, now: i64, hud_sensor: &hud_sensor::HudSensor) {
        let live_entries = self.activity.all_active_live_agents();
        let completed_entries = self.activity.take_completed_live_agents();
        let (live_snapshot, newly_completed) = self.live_tracker.sync(
            live_entries,
            completed_entries,
            now,
            self.config.notifications.min_duration_secs,
            &self.config.privacy,
        );
        if let Some(snapshot) = live_snapshot {
            match live_agents::save_live_snapshot(&self.live_path, &snapshot) {
                Ok(()) => self.live_tracker.mark_published(&snapshot),
                Err(error) => log_line(&format!("Could not save live-agents.json: {error}")),
            }
        }
        let newly_waiting = self.live_tracker.take_newly_waiting();
        let completed_peek = self.live_tracker.take_completed_for_peek();
        let hud_handles_alerts = self.config.hud.enabled && self.config.hud.auto_peek;
        let should_auto_peek = (self.config.notifications.notify_on_complete && completed_peek)
            || !newly_waiting.is_empty();
        if self.config.notifications.notify_on_complete && !hud_handles_alerts {
            for done in newly_completed {
                let dur = live_agents::format_duration_short(done.duration_ms);
                let step_suffix = events::StepSummary::from_steps(&done.steps)
                    .map(|summary| format!(" · {}", summary.count_label()))
                    .unwrap_or_default();
                let title = format!("{} finished", done.provider_name);
                let body = match &done.agent {
                    Some(agent) if !agent.is_empty() => {
                        format!("{} ({agent}) · {dur}{step_suffix}", done.project)
                    }
                    _ => format!("{} · {dur}{step_suffix}", done.project),
                };
                tray::post_notification(title, body);
            }
        }
        if should_auto_peek {
            hud_sensor.trigger_auto_peek();
        }
    }

    fn publish(&mut self, now: i64, desired: &[PresenceSnapshot], desired_changed: bool) {
        let has_presence = !desired.is_empty();
        let needed_connected = self.publisher.all_needed_connected(desired.len());
        let allow_reconnect = self
            .schedule
            .can_publish(now, has_presence, needed_connected);
        let force_refresh = self
            .schedule
            .force_refresh(now, has_presence, needed_connected);
        let flush_due = self.publisher.has_due_flush(now);
        if allow_reconnect
            || force_refresh
            || flush_due
            || (desired_changed && self.publisher.is_connected())
        {
            let sync_res = self.publisher.sync_many(
                desired,
                now,
                force_refresh,
                allow_reconnect,
                &self.config.privacy,
            );
            if let Err(error) = sync_res {
                log_line(&format!("publisher.sync error: {error}"));
                self.schedule.publish_failed(now);
            } else {
                self.schedule.published(
                    now,
                    self.publisher.all_needed_connected(desired.len()),
                    force_refresh,
                );
            }
        }
    }

    fn set_presence_config(&mut self, config: AppConfig) {
        self.config = config;
        let ids = self.config.effective_discord_application_ids();
        if ids != self.effective_application_ids {
            self.publisher.clear_all(&self.config.privacy);
            self.publisher = DiscordPublisher::new(ids.clone());
            self.effective_application_ids = ids;
        }
    }

    fn handle_paths(&mut self, paths: Vec<PathBuf>, hud_sensor: &hud_sensor::HudSensor) {
        if let Some(preloader) = &self.usage_preloader {
            match usage_cache::classify_changed_paths(&paths, &self.config_path, &self.rates_path) {
                usage_cache::PathChange::RatesChanged => preloader.request_refresh(),
                usage_cache::PathChange::SessionDirty => preloader.mark_dirty(),
                usage_cache::PathChange::None => {}
            }
        }
        let mut reload_config = false;
        for path in paths {
            if path == self.config_path {
                reload_config = true;
                continue;
            }
            self.ingestion.handle_path(&mut self.activity, &path);
        }

        if reload_config && let Ok(reloaded) = self.config.reload(&self.config_path) {
            self.set_presence_config(reloaded);
            sync_start_with_windows(self.config.start_with_windows);
            hud_sensor.update(&self.config.hud);
        }
    }

    fn handle_event(
        &mut self,
        event: WorkerEvent,
        hud_sensor: &hud_sensor::HudSensor,
        watches: &Watches,
    ) -> ControlFlow<()> {
        match event {
            WorkerEvent::Resume => {
                hud_sensor.resume();
                if let Some(preloader) = &self.usage_preloader {
                    preloader.request_refresh();
                }
            }
            WorkerEvent::Paths(paths) => self.handle_paths(paths, hud_sensor),
            WorkerEvent::ToggleEnabled => {
                self.config.enabled = !self.config.enabled;
                let _ = self.config.save(&self.config_path);
            }
            WorkerEvent::ToggleDualPresence => {
                if let Ok(updated) = self.config.toggle_dual_presence_file(&self.config_path) {
                    self.set_presence_config(updated);
                }
            }
            WorkerEvent::ToggleTopHud => self.apply_hud_update(
                hud_sensor,
                "HUD setting",
                self.config.toggle_hud_enabled_file(&self.config_path),
            ),
            WorkerEvent::SetHudPet(pet) => self.apply_hud_update(
                hud_sensor,
                "HUD pet",
                self.config.set_hud_pet_file(&self.config_path, pet),
            ),
            WorkerEvent::SetTheme(theme) => self.apply_hud_update(
                hud_sensor,
                "theme",
                self.config.set_theme_file(&self.config_path, theme),
            ),
            WorkerEvent::ToggleForegroundDetection => {
                self.config.foreground_detection = !self.config.foreground_detection;
                let _ = self.config.save(&self.config_path);
            }
            WorkerEvent::ToggleStartup => {
                self.config.start_with_windows = !self.config.start_with_windows;
                match config::set_start_with_windows(self.config.start_with_windows) {
                    Ok(()) => {
                        let _ = self.config.save(&self.config_path);
                    }
                    Err(error) => {
                        log_line(&format!("Could not toggle Start with Windows: {error}"));
                        self.config.start_with_windows = !self.config.start_with_windows;
                    }
                }
            }
            WorkerEvent::TestPresence => {
                self.schedule.start_test(now_ms());
            }
            WorkerEvent::ToggleReasoning => self.toggle_privacy(|p| &mut p.share_reasoning),
            WorkerEvent::ToggleProjectNames => self.toggle_privacy(|p| &mut p.show_project_names),
            WorkerEvent::ToggleFileNames => self.toggle_privacy(|p| &mut p.show_file_names),
            WorkerEvent::OpenDiagnostics => {
                let discord = self.publisher.diagnostic_status(self.config.dual_presence);
                let report = diagnostics::DiagnosticSnapshot {
                    ingestion: &self.ingestion,
                    activity: &self.activity,
                    config: &self.config,
                    focused: self.schedule.detected_provider(),
                    discord: &discord,
                    watches: &watches.status,
                }
                .render();
                let path = self.config_path.with_file_name("diagnostics.txt");
                match std::fs::write(&path, report) {
                    Ok(()) => {
                        let _ = std::process::Command::new("notepad.exe").arg(path).spawn();
                    }
                    Err(error) => log_line(&format!("Could not write diagnostics: {error}")),
                }
            }
            WorkerEvent::OpenConfig => {
                let _ = std::process::Command::new("notepad.exe")
                    .arg(&self.config_path)
                    .spawn();
            }
            WorkerEvent::Exit => return ControlFlow::Break(()),
        }
        ControlFlow::Continue(())
    }

    fn toggle_privacy(&mut self, field: fn(&mut config::PrivacySettings) -> &mut bool) {
        let flag = field(&mut self.config.privacy);
        *flag = !*flag;
        if let Err(error) = self.config.save(&self.config_path) {
            log_line(&format!("Could not save privacy settings: {error}"));
        }
    }

    fn apply_hud_update(
        &mut self,
        hud_sensor: &hud_sensor::HudSensor,
        setting: &str,
        result: Result<AppConfig, String>,
    ) {
        match result {
            Ok(updated) => {
                self.config = updated;
                hud_sensor.update(&self.config.hud);
            }
            Err(error) => log_line(&format!("Could not save {setting}: {error}")),
        }
    }
}

fn build_test_presences(
    started_at_ms: i64,
    max_slots: usize,
    priority: &[Provider],
) -> Vec<PresenceSnapshot> {
    let first = priority.first().copied().unwrap_or(Provider::Codex);
    let mut snapshots = vec![PresenceSnapshot {
        provider: first,
        project: "Discodex Test".to_string(),
        project_stack: Some("Rust".to_string()),
        current_file: None,
        current_language: None,
        activity: "Testing rich presence".to_string(),
        phase: state::Phase::Thinking,
        started_at_ms,
        agent: Some("DeepCoder".to_string()),
        reasoning: Some("Evaluating test presence".to_string()),
        step_summary: None,
    }];
    if max_slots >= 2 {
        let second = priority
            .iter()
            .copied()
            .find(|&provider| provider != first)
            .unwrap_or(if first == Provider::ClaudeCode {
                Provider::Codex
            } else {
                Provider::ClaudeCode
            });
        snapshots.push(PresenceSnapshot {
            provider: second,
            project: "Discodex Dual Test".to_string(),
            project_stack: Some("Rust".to_string()),
            current_file: None,
            current_language: None,
            activity: "Testing second rich presence".to_string(),
            phase: state::Phase::RunningTools,
            started_at_ms,
            agent: None,
            reasoning: None,
            step_summary: None,
        });
    }
    snapshots
}

fn update_status(
    shared: &Arc<Mutex<TrayStatus>>,
    config: &AppConfig,
    effective_application_ids: &[String],
    publisher: &DiscordPublisher,
    desired: &[PresenceSnapshot],
) {
    let text = if !config.enabled {
        "Presence disabled".to_string()
    } else if effective_application_ids.is_empty() {
        "Discord Application ID missing from this build".to_string()
    } else if desired.len() >= 2 {
        let summary = desired
            .iter()
            .take(2)
            .map(|presence| {
                format!(
                    "{} ({})",
                    presence.provider.display_name(),
                    presence.project
                )
            })
            .collect::<Vec<_>>()
            .join(" + ");
        let formatted = if publisher.all_needed_connected(desired.len()) {
            summary
        } else if publisher.is_connected() {
            let missing_slot = (!publisher.slot_connected(0))
                .then_some(1)
                .or_else(|| (!publisher.slot_connected(1)).then_some(2));
            match missing_slot {
                Some(slot) => format!("Slot {slot} unavailable — {summary}"),
                None => format!("Discord partially unavailable — {summary}"),
            }
        } else {
            format!("Discord unavailable — {summary}")
        };
        truncate_status(formatted)
    } else if let Some(presence) = desired.first() {
        let phase = presence.phase.label();
        let agent_part = presence
            .agent
            .as_deref()
            .map(|a| format!(" ({a})"))
            .unwrap_or_default();
        let reasoning_part = match &presence.reasoning {
            Some(r) if presence.phase == state::Phase::Thinking => format!(" — Reasoning: {r}"),
            Some(r) if !r.trim().is_empty() => format!(" — {} — Reasoning: {r}", presence.activity),
            _ => format!(" — {}", presence.activity),
        };
        let formatted = if publisher.is_connected() {
            format!(
                "{}{agent_part} • {phase} — {}{reasoning_part}",
                presence.provider.display_name(),
                presence.project
            )
        } else {
            format!(
                "Discord unavailable — {}{agent_part} • {phase} — {}{reasoning_part}",
                presence.provider.display_name(),
                presence.project
            )
        };
        truncate_status(formatted)
    } else {
        "Idle".to_string()
    };

    if let Ok(mut status) = shared.lock() {
        status.enabled = config.enabled;
        status.foreground_detection = config.foreground_detection;
        status.dual_presence = config.dual_presence;
        status.hud_enabled = config.hud.enabled;
        status.theme = config.theme();
        status.hud_pet = config.hud.pet_choice();
        status.start_with_windows = config.start_with_windows;
        status.privacy = config.privacy.clone();
        status.text = text;
    }
}

fn truncate_status(formatted: String) -> String {
    if formatted.len() > 127 {
        let mut end = 127;
        while end > 0 && !formatted.is_char_boundary(end) {
            end -= 1;
        }
        formatted[..end].to_string()
    } else {
        formatted
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ingestion::apply_historical_lines;

    #[test]
    fn deepseek_session_tracks_model_parallel_tools_and_all_turn_endings() {
        use serde_json::json;
        let path = std::path::Path::new("session.v4.jsonl.zstd");
        let provider = Provider::DeepSeekHarness;
        let started = 1_792_540_721_885_i64;
        let mut activity = ActivityState::default();
        let expected_project = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("Discodex")
            .to_string();
        let header = json!({"type":"session","version":4,"cwd":env!("CARGO_MANIFEST_DIR"),"createdAt":started});
        let model = json!({"type":"request/header","time":started,"data":{"header":{"config":{"model":"deepseek-v4-pro","reasoningEffort":"high","apiKey":"PRIVATE_KEY"}}}});
        apply_historical_lines(
            &mut activity,
            path,
            provider,
            vec![header.to_string(), model.to_string()],
            started,
        );
        assert!(activity.selected_presence().is_none());
        let start = json!({"type":"turn/start","time":started,"data":{"turn":1}});
        let tool = |id: &str, name: &str, file: &str| {
            json!({"type":"tool/call","time":started+1,"data":{"callId":id,"name":name,"arguments":json!({"file_path":file,"content":"PRIVATE_CONTENT"}).to_string()}}).to_string()
        };
        apply_historical_lines(
            &mut activity,
            path,
            provider,
            vec![
                start.to_string(),
                tool("read", "read", "C:/private/src/lib.rs"),
                tool("write", "write", "C:/private/src/main.rs"),
            ],
            started,
        );
        let snapshot = activity.selected_presence().unwrap();
        assert_eq!(snapshot.agent.as_deref(), Some("deepseek-v4-pro (high)"));
        assert_eq!(snapshot.project, expected_project);
        assert_eq!(snapshot.project_stack.as_deref(), Some("Rust"));
        assert_eq!(snapshot.current_file.as_deref(), Some("main.rs"));
        assert_eq!(snapshot.phase, state::Phase::RunningTools);
        assert_eq!(snapshot.started_at_ms, started);
        assert!(snapshot.reasoning.is_none());
        assert!(!format!("{snapshot:?}").contains("PRIVATE"));
        assert!(!format!("{snapshot:?}").contains("C:/private"));

        let result = |id: &str| {
            json!({"type":"tool/result","time":started+2,"data":{"message":{"toolCallId":id,"content":"PRIVATE_OUTPUT"}}}).to_string()
        };
        apply_historical_lines(
            &mut activity,
            path,
            provider,
            vec![result("write"), result("unknown")],
            started,
        );
        let snapshot = activity.selected_presence().unwrap();
        assert_eq!(snapshot.phase, state::Phase::RunningTools);
        assert_eq!(snapshot.current_file.as_deref(), Some("lib.rs"));
        apply_historical_lines(&mut activity, path, provider, vec![result("read")], started);
        assert_eq!(
            activity.selected_presence().unwrap().phase,
            state::Phase::Thinking
        );
        for reason in ["completed", "aborted", "error", "blocked", "interrupted"] {
            apply_historical_lines(&mut activity, path, provider, vec![start.to_string(), json!({"type":"turn/end","time":started+3,"data":{"reason":{"kind":reason,"error":"PRIVATE_ERROR"}}}).to_string()], started);
            assert!(activity.selected_presence().is_none());
        }
        apply_historical_lines(
            &mut activity,
            path,
            provider,
            vec![start.to_string()],
            started,
        );
        activity.discard_stale_active(started + 180_001, 180_000);
        assert!(activity.selected_presence().is_none());
        apply_historical_lines(
            &mut activity,
            path,
            provider,
            vec![
                start.to_string(),
                json!({"type":"session/end-seed"}).to_string(),
            ],
            started,
        );
        assert!(activity.selected_presence().is_none());
    }

    #[test]
    fn parses_cli_actions() {
        assert_eq!(
            parse_cli_action(Vec::<&str>::new()),
            CliAction::Run { replace: false }
        );
        assert_eq!(parse_cli_action(["--quit"]), CliAction::Quit);
        assert_eq!(parse_cli_action(["--stop"]), CliAction::Quit);
        assert_eq!(parse_cli_action(["--recover"]), CliAction::Recover);
        assert_eq!(
            parse_cli_action(["--replace"]),
            CliAction::Run { replace: true }
        );
        assert_eq!(
            parse_cli_action(["--restart"]),
            CliAction::Run { replace: true }
        );
        assert_eq!(parse_cli_action(["--usage"]), CliAction::Usage);
        assert_eq!(parse_cli_action(["--presence"]), CliAction::Usage);
        assert_eq!(parse_cli_action(["--live"]), CliAction::Usage);
        assert_eq!(parse_cli_action(["--budgets"]), CliAction::Usage);
        assert_eq!(parse_cli_action(["--workbench"]), CliAction::Usage);
        assert_eq!(parse_cli_action(["--diagnostics"]), CliAction::Diagnostics);
        assert_eq!(
            parse_cli_action(["--stats"]),
            CliAction::Stats(cli_stats::StatsCliOptions {
                target: cli_stats::StatsTarget::Overview,
                period: usage::UsagePeriod::Week,
                json: false,
            })
        );
        assert_eq!(
            parse_cli_action(["--stats", "--period", "30d", "--json"]),
            CliAction::Stats(cli_stats::StatsCliOptions {
                target: cli_stats::StatsTarget::Overview,
                period: usage::UsagePeriod::Month,
                json: true,
            })
        );
        assert_eq!(
            parse_cli_action(["--live", "--json"]),
            CliAction::Stats(cli_stats::StatsCliOptions {
                target: cli_stats::StatsTarget::Live,
                period: usage::UsagePeriod::Week,
                json: true,
            })
        );
        assert_eq!(
            parse_cli_action(["--projects", "--period=all", "--json"]),
            CliAction::Stats(cli_stats::StatsCliOptions {
                target: cli_stats::StatsTarget::Projects,
                period: usage::UsagePeriod::All,
                json: true,
            })
        );
        assert_eq!(
            parse_cli_action(["--sessions", "--period", "24h", "--json"]),
            CliAction::Stats(cli_stats::StatsCliOptions {
                target: cli_stats::StatsTarget::Sessions,
                period: usage::UsagePeriod::Last24h,
                json: true,
            })
        );

        let dual_test = build_test_presences(1_000, 2, &[Provider::T3Code, Provider::Cursor]);
        assert_eq!(dual_test.len(), 2);
        assert_eq!(dual_test[0].provider, Provider::T3Code);
        assert_eq!(dual_test[1].provider, Provider::Cursor);

        let single_test = build_test_presences(1_000, 1, &[]);
        assert_eq!(single_test.len(), 1);
        assert_eq!(single_test[0].provider, Provider::Codex);
    }
}
