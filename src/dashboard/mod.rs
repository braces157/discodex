mod appearance;
mod budgets;
mod chart_canvas;
mod chart_curves;
mod chart_math;
mod chart_readout;
mod charts;
mod controls;
mod donut;
mod format;
mod heatmap;
mod hud;
mod live;
mod models;
mod presence;
mod projects;
mod providers;
mod series;
mod sessions;
mod sparkline;
mod summary;
mod theme;
mod view;
mod window;
mod worker;

use std::{
    cell::Cell,
    collections::BTreeSet,
    io,
    path::PathBuf,
    rc::Rc,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use gpui::{
    App, Application, Bounds, Context, FocusHandle, IntoElement, Pixels, Render, Subscription,
    Timer, TitlebarOptions, Window, WindowBackgroundAppearance, WindowBounds, WindowKind,
    WindowOptions, div, point, prelude::*, px, rgb, rgba, size,
};

use self::{
    budgets::BudgetSlot,
    chart_math::SpringState,
    format::{
        ChartStyle, HeatmapTab, LayoutMode, Metric, ModelSort, StackBreakdown, sort_model_rows,
    },
    heatmap::HeatmapHover,
    projects::ProjectSort,
    sessions::SessionSort,
    theme::{Assets, BG_CANVAS, BORDER_OUTER, FONT_UI, TEXT_PRIMARY},
    view::toggle_chart_style,
    window::{Placement, acquire_usage_mutex, focus_existing},
    worker::{Update, Worker},
};
use crate::{
    config::SubscriptionPlan,
    live_agents::{self, LiveAgentSnapshot},
    provider,
    usage::{UsageBundle, UsagePeriod, UsageRow, UsageSnapshot, usage_scope_key},
    usage_cache::{self, CacheStamp, CachedUsage, FRESH_CACHE_MAX_AGE_MS},
};

pub use hud::run_hud;
pub use window::{
    close_hud_window, is_hud_open, show, show_presence, show_workbench, signal_hud_peek, spawn_hud,
};

pub fn run_standalone() -> Result<(), Box<dyn std::error::Error>> {
    let workbench = std::env::args().any(|arg| arg == "--workbench");
    let Some(_guard) = acquire_usage_mutex(workbench)? else {
        return Ok(());
    };
    let initial_layout = if workbench
        || std::env::args().any(|arg| {
            matches!(
                arg.as_str(),
                "--wide" | "--projects" | "--sessions" | "--live" | "--budgets"
            )
        }) {
        LayoutMode::Wide
    } else {
        LayoutMode::Compact
    };
    let (logical_w, logical_h) = if workbench {
        (1140.0, 820.0)
    } else {
        initial_layout.dimensions()
    };
    let placement = Placement::initial_for(
        logical_w,
        logical_h,
        workbench || initial_layout == LayoutMode::Wide,
    );
    let error = Arc::new(Mutex::new(None));
    let result = error.clone();
    Application::new().run(move |cx: &mut App| {
        let bounds = if workbench {
            Bounds::centered(None, size(px(logical_w), px(logical_h)), cx)
        } else {
            Bounds::new(
                point(px(40.), px(40.)),
                size(
                    px(placement.width as f32 / placement.scale),
                    px(placement.height as f32 / placement.scale),
                ),
            )
        };
        let options = if workbench {
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Discodex Workbench".into()),
                    ..Default::default()
                }),
                kind: WindowKind::Normal,
                is_movable: true,
                is_resizable: true,
                is_minimizable: true,
                window_background: WindowBackgroundAppearance::Opaque,
                ..Default::default()
            }
        } else {
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: None,
                kind: WindowKind::PopUp,
                is_movable: false,
                is_resizable: false,
                is_minimizable: false,
                window_background: WindowBackgroundAppearance::Opaque,
                ..Default::default()
            }
        };
        if let Err(problem) = cx.open_window(options, |window, cx| {
            window.set_window_title(if workbench {
                "Discodex Workbench"
            } else {
                "Discodex Usage"
            });
            window.on_window_should_close(cx, |_, cx| {
                cx.quit();
                true
            });
            cx.new(|cx| Dashboard::new(window, cx, initial_layout, workbench))
        }) {
            *result
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(problem.to_string());
            cx.quit();
            return;
        }
        if workbench {
            window::install_workbench_resize_guard();
        } else {
            placement.apply();
        }
        cx.activate(true);
    });
    if let Some(error) = error
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take()
    {
        return Err(io::Error::other(error).into());
    }
    let _ = focus_existing;
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DashboardTab {
    Live,
    Usage,
    Projects,
    Sessions,
    Budgets,
    Presence,
}

#[derive(Clone)]
pub enum Action {
    Period(UsagePeriod),
    Metric(Metric),
    ChartStyle(ChartStyle),
    StackBy(StackBreakdown),
    PinBaseline(Option<usize>),
    ClearChartSelection,
    ScrubChart(isize),
    HeatmapTab(HeatmapTab),
    ModelSort(ModelSort),
    ProjectSort(ProjectSort),
    SessionSort(SessionSort),
    ProviderFilter(Option<String>),
    ProjectFilter(Option<String>),
    DrillProject(String),
    ToggleModel((String, String, String)),
    ToggleSession((String, String)),
    ToggleCompletedSteps((String, i64)),
    LoadMoreSessions,
    SelectTab(DashboardTab),
    SaveSnapshot,
    PurgeArchive,
    SetDualPresence(bool),
    AddPriorityProvider(provider::Provider),
    RemovePriorityProvider(provider::Provider),
    MovePriorityProvider(provider::Provider, isize),
    ClearPriorityProviders,
    OpenPresenceConfig,
    ReloadPresenceConfig,
    ToggleNotifyOnComplete,
    SetBudget(BudgetSlot, Option<f64>),
    AddSubscription(SubscriptionPlan),
    RemoveSubscription(SubscriptionPlan),
    OpenWorkbench,
    ToggleLayout,
    Refresh,
    Close,
    Info,
    Rates,
    Pin,
}

type ChartSignature = Vec<(String, Option<u64>, Option<u64>, u64)>;

pub struct Dashboard {
    focus: FocusHandle,
    _activation: Subscription,
    pub assets: Assets,
    worker: Option<Worker>,
    pub tab: DashboardTab,
    pub workbench: bool,
    pub presence: presence::PresenceSettingsState,
    pub live_snapshot: Option<LiveAgentSnapshot>,
    live_path: Option<PathBuf>,
    live_stamp: Option<CacheStamp>,
    live_last_tick: Instant,
    pub layout: LayoutMode,
    pub period: UsagePeriod,
    pub metric: Metric,
    pub chart_style: ChartStyle,
    pub stack_by: StackBreakdown,
    pub heatmap_tab: HeatmapTab,
    pub model_sort: ModelSort,
    pub project_sort: ProjectSort,
    pub session_sort: SessionSort,
    pub project_filter: Option<String>,
    pub expanded_sessions: BTreeSet<(String, String)>,
    pub expanded_completed_steps: BTreeSet<(String, i64)>,
    pub session_visible_limit: usize,
    pub confirm_purge: bool,
    pub bundle: Option<UsageBundle>,
    scope_key: String,
    cache_path: Option<PathBuf>,
    cache_generation: u64,
    cache_stamp: Option<CacheStamp>,
    waiting_for_tray: Option<Instant>,
    pub hovered_chart_idx: Option<usize>,
    pub pinned_baseline_idx: Option<usize>,
    pub drag_anchor_idx: Option<usize>,
    pub selected_range: Option<(usize, usize)>,
    pub plot_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    pub last_chart_len: usize,
    pub cursor_x_spring: SpringState,
    pub cursor_y_spring: SpringState,
    pub reveal_start: Instant,
    pub has_revealed_chart: bool,
    pub last_anim_tick: Instant,
    pub hovered_heatmap: Option<HeatmapHover>,
    pub provider_filter: Option<String>,
    pub expanded_models: BTreeSet<(String, String, String)>,
    user_touched_model_expand: bool,
    pub refreshing: bool,
    last_request: Instant,
    pub error: Option<String>,
    pub rates_message: Option<String>,
    pub info_open: bool,
    theme_picker: Option<appearance::Picker>,
    has_activated: bool,
    pub pinned: bool,
}

impl Dashboard {
    fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        layout: LayoutMode,
        workbench: bool,
    ) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window);
        let activation = cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.has_activated = true;
            } else if this.has_activated && !this.pinned && !this.workbench {
                cx.quit();
            }
        });
        let sources = provider::session_sources();
        let (rates_path, cache_path, scope_key, cached, stamp, worker, error) =
            match usage_cache::resolve_default_paths() {
                Ok((rates_path, cache_path)) => {
                    let scope_key = usage_scope_key(&sources, &rates_path);
                    let (cached, stamp) =
                        usage_cache::load_cache_with_stamp(&cache_path, &scope_key);
                    let (worker, error) = match Worker::start(
                        sources,
                        rates_path.clone(),
                        cache_path.clone(),
                        scope_key.clone(),
                    ) {
                        Ok(worker) => (Some(worker), None),
                        Err(error) => (None, Some(format!("Cannot start usage scan. {error}"))),
                    };
                    (
                        Some(rates_path),
                        Some(cache_path),
                        scope_key,
                        cached,
                        stamp,
                        worker,
                        error,
                    )
                }
                Err(error) => (
                    None,
                    None,
                    String::new(),
                    None,
                    None,
                    None,
                    Some(format!("Cannot locate rate settings. {error}")),
                ),
            };
        let initial_tab = if std::env::args().any(|argument| argument == "--presence") {
            DashboardTab::Presence
        } else if std::env::args().any(|argument| argument == "--live") {
            DashboardTab::Live
        } else if std::env::args().any(|argument| argument == "--budgets") {
            DashboardTab::Budgets
        } else if std::env::args().any(|argument| argument == "--projects") {
            DashboardTab::Projects
        } else if std::env::args().any(|argument| argument == "--sessions") {
            DashboardTab::Sessions
        } else {
            DashboardTab::Usage
        };
        let live_path = crate::config::AppConfig::path()
            .ok()
            .map(|p| live_agents::live_snapshot_path(&p));
        let (live_snapshot, live_stamp) = match live_path.as_deref() {
            Some(path) => (
                live_agents::load_live_snapshot_checked(path),
                usage_cache::cache_file_stamp(path),
            ),
            None => (None, None),
        };
        let mut dashboard = Self {
            focus,
            _activation: activation,
            assets: Assets::load(),
            worker,
            tab: initial_tab,
            workbench,
            presence: presence::PresenceSettingsState::load(),
            live_snapshot,
            live_path,
            live_stamp,
            live_last_tick: Instant::now(),
            layout,
            period: UsagePeriod::Week,
            metric: Metric::Tokens,
            chart_style: ChartStyle::AreaLine,
            stack_by: StackBreakdown::TokenMix,
            heatmap_tab: HeatmapTab::Calendar,
            model_sort: ModelSort::Tokens,
            project_sort: ProjectSort::Cost,
            session_sort: SessionSort::Recent,
            project_filter: None,
            expanded_sessions: BTreeSet::new(),
            expanded_completed_steps: BTreeSet::new(),
            session_visible_limit: 80,
            confirm_purge: false,
            bundle: None,
            scope_key,
            cache_path,
            cache_generation: 0,
            cache_stamp: stamp,
            waiting_for_tray: None,
            hovered_chart_idx: None,
            pinned_baseline_idx: None,
            drag_anchor_idx: None,
            selected_range: None,
            plot_bounds: Rc::new(Cell::new(None)),
            last_chart_len: 0,
            cursor_x_spring: SpringState::default(),
            cursor_y_spring: SpringState::default(),
            reveal_start: Instant::now(),
            has_revealed_chart: false,
            last_anim_tick: Instant::now(),
            hovered_heatmap: None,
            provider_filter: None,
            expanded_models: BTreeSet::new(),
            user_touched_model_expand: false,
            refreshing: false,
            last_request: Instant::now(),
            error,
            rates_message: None,
            info_open: false,
            theme_picker: None,
            has_activated: window.is_window_active(),
            pinned: std::env::args().any(|argument| argument == "--pin"),
        };
        if let Some(cached) = cached {
            let rates_changed = rates_path.as_deref().is_some_and(|path| {
                usage_cache::rates_fingerprint(path) != cached.rates_fingerprint
            });
            let now_ms = crate::now_ms();
            let age_ms = now_ms.saturating_sub(cached.bundle.refreshed_at_ms());
            let hour_rolled = crate::usage::current_hour_start_ms(cached.bundle.refreshed_at_ms())
                != crate::usage::current_hour_start_ms(now_ms);
            dashboard.bundle = Some(cached.bundle);
            dashboard.cache_generation = cached.generation;
            if layout == LayoutMode::Wide {
                dashboard.maybe_auto_expand_wide();
            }
            if dashboard.error.is_none()
                && (rates_changed || hour_rolled || age_ms > FRESH_CACHE_MAX_AGE_MS)
            {
                dashboard.request_refresh(rates_changed);
            }
        } else if dashboard.error.is_none() {
            dashboard.request_refresh(true);
        }
        cx.spawn(async move |this, cx| {
            loop {
                Timer::after(Duration::from_millis(150)).await;
                if this.update(cx, |this, cx| this.poll(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        dashboard
    }

    pub fn current_snapshot(&self) -> Option<&UsageSnapshot> {
        self.bundle
            .as_ref()
            .map(|bundle| bundle.for_period(self.period))
    }

    fn maybe_auto_expand_wide(&mut self) {
        if self.user_touched_model_expand || !self.expanded_models.is_empty() {
            return;
        }
        let Some(snapshot) = self.current_snapshot() else {
            return;
        };
        let rows: Vec<UsageRow> = snapshot
            .rows
            .iter()
            .filter(|row| {
                self.provider_filter
                    .as_ref()
                    .is_none_or(|filter| &row.provider == filter)
            })
            .cloned()
            .collect();
        let sorted = sort_model_rows(&rows, self.model_sort);
        if let Some(row) = sorted.get(1).or_else(|| sorted.first()) {
            self.expanded_models.insert((
                row.provider.clone(),
                row.model.clone(),
                row.effort.clone(),
            ));
        }
    }

    fn prune_provider_filter(&mut self) {
        if let Some(filter) = &self.provider_filter
            && !self
                .current_snapshot()
                .is_some_and(|snapshot| snapshot.rows.iter().any(|row| &row.provider == filter))
        {
            self.provider_filter = None;
        }
    }

    fn active_chart_signature(&self) -> Option<ChartSignature> {
        let snapshot = self.current_snapshot()?;
        let distinct: Vec<String> = format::compute_provider_shares(&snapshot.rows)
            .into_iter()
            .map(|p| p.slug)
            .collect();
        let (points, _, _) = series::build_chart_series(
            snapshot,
            self.period,
            self.provider_filter.as_deref(),
            &distinct,
        );
        Some(
            points
                .into_iter()
                .map(|p| {
                    let val = p.value(self.metric).map(f64::to_bits);
                    (p.label, val, p.cost.map(f64::to_bits), p.requests)
                })
                .collect(),
        )
    }

    fn apply_cached_bundle(&mut self, cached: CachedUsage) -> bool {
        let is_newer = self.bundle.as_ref().is_none_or(|current| {
            usage_cache::is_newer_bundle(
                current.all.archive.archive_revision,
                current.refreshed_at_ms(),
                self.cache_generation,
                &cached,
            )
        });
        if !is_newer {
            return false;
        }
        let prev_sig = self.active_chart_signature();
        let prev_filter = self.provider_filter.clone();
        self.bundle = Some(cached.bundle);
        self.cache_generation = self.cache_generation.max(cached.generation);
        self.prune_provider_filter();
        if self.layout == LayoutMode::Wide {
            self.maybe_auto_expand_wide();
        }
        let next_sig = self.active_chart_signature();
        if prev_sig != next_sig || prev_filter != self.provider_filter {
            self.hovered_chart_idx = None;
            self.pinned_baseline_idx = None;
            self.drag_anchor_idx = None;
            self.selected_range = None;
            self.hovered_heatmap = None;
        }
        self.refreshing = false;
        self.waiting_for_tray = None;
        self.error = None;
        true
    }

    fn request_refresh(&mut self, show_indicator: bool) {
        if !self.scope_key.is_empty() && usage_cache::signal_preloader_refresh(&self.scope_key) {
            self.error = None;
            self.last_request = Instant::now();
            if show_indicator || self.bundle.is_none() {
                self.refreshing = true;
            }
            self.waiting_for_tray = Some(Instant::now());
        } else if let Some(worker) = &self.worker {
            self.error = None;
            self.last_request = Instant::now();
            if show_indicator || self.bundle.is_none() {
                self.refreshing = true;
            }
            self.waiting_for_tray = None;
            worker.scan();
        } else {
            self.refreshing = false;
            self.waiting_for_tray = None;
            if self.error.is_none() {
                self.error =
                    Some("The local usage worker is unavailable. Reopen Usage to retry.".into());
            }
        }
    }

    fn poll(&mut self, cx: &mut Context<Self>) {
        let mut changed = false;
        if self.presence.poll_disk_changes() {
            changed = true;
        }
        if let Some(live_path) = &self.live_path {
            let stamp = usage_cache::cache_file_stamp(live_path);
            if stamp != self.live_stamp {
                self.live_stamp = stamp;
                self.live_snapshot = live_agents::load_live_snapshot_checked(live_path);
                changed = true;
            }
        }
        if self
            .live_snapshot
            .as_ref()
            .is_some_and(|s| !s.active.is_empty())
            && self.live_last_tick.elapsed() >= Duration::from_secs(1)
        {
            self.live_last_tick = Instant::now();
            if !crate::instance::is_running() {
                if let Some(snapshot) = self.live_snapshot.as_mut() {
                    snapshot.active.clear();
                }
                changed = true;
            } else if self.tab == DashboardTab::Live {
                changed = true;
            }
        }
        if let Some(cache_path) = &self.cache_path {
            let stamp = usage_cache::cache_file_stamp(cache_path);
            if stamp.is_some()
                && (stamp != self.cache_stamp
                    || (self.waiting_for_tray.is_some() && self.bundle.is_none()))
            {
                let (cached, stable_stamp) =
                    usage_cache::load_cache_with_stamp(cache_path, &self.scope_key);
                self.cache_stamp = stable_stamp;
                if let Some(cached) = cached
                    && self.apply_cached_bundle(cached)
                {
                    changed = true;
                }
            }
        }
        if let Some(started_at) = self.waiting_for_tray {
            let preloader_gone =
                self.scope_key.is_empty() || !usage_cache::is_preloader_running(&self.scope_key);
            let timed_out = if self.bundle.is_none() {
                started_at.elapsed() >= Duration::from_secs(20)
            } else {
                started_at.elapsed() >= Duration::from_secs(15)
            };
            if preloader_gone || timed_out {
                self.waiting_for_tray = None;
                if let Some(worker) = &self.worker {
                    worker.scan();
                } else {
                    self.refreshing = false;
                    if self.error.is_none() {
                        self.error = Some(
                            "Background usage refresh timed out. Reopen Usage or retry.".into(),
                        );
                    }
                }
                changed = true;
            }
        }
        let mut worker_updates = Vec::new();
        let mut worker_disconnected = false;
        if let Some(worker) = &self.worker {
            loop {
                match worker.updates.try_recv() {
                    Ok(update) => worker_updates.push(update),
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        worker_disconnected = true;
                        break;
                    }
                }
            }
        }
        for update in worker_updates {
            match update {
                Update::Bundle(cached) => {
                    let today = usage_cache::current_local_date();
                    let bundle_date =
                        usage_cache::local_date_for_ms(cached.bundle.refreshed_at_ms());
                    if cached.local_date != today || bundle_date.as_deref() != Some(today.as_str())
                    {
                        self.refreshing = false;
                        self.waiting_for_tray = None;
                        self.request_refresh(self.bundle.is_none());
                        changed = true;
                        continue;
                    }
                    if self.apply_cached_bundle(*cached) {
                        self.cache_stamp = None;
                        changed = true;
                    } else if self.waiting_for_tray.is_none() && self.refreshing {
                        self.refreshing = false;
                        self.error = None;
                        changed = true;
                    }
                }
                Update::ScanError(error) => {
                    self.error = Some(error);
                    self.refreshing = false;
                    self.waiting_for_tray = None;
                    changed = true;
                }
                Update::ArchiveNotice(result) => {
                    self.rates_message = Some(match result {
                        Ok(msg) => msg,
                        Err(error) => error,
                    });
                    self.refreshing = false;
                    changed = true;
                }
                Update::Rates(result) => {
                    self.rates_message = Some(match result {
                        Ok(()) => "Custom rates opened in Notepad. Save, then refresh.".into(),
                        Err(error) => error,
                    });
                    changed = true;
                }
            }
        }
        if worker_disconnected {
            self.worker = None;
            if self.error.is_none() {
                self.error =
                    Some("The local usage worker is unavailable. Reopen Usage to retry.".into());
            }
            self.refreshing = false;
            self.waiting_for_tray = None;
            changed = true;
        }
        if !self.refreshing
            && self.waiting_for_tray.is_none()
            && self.error.is_none()
            && self.last_request.elapsed() >= Duration::from_secs(10)
        {
            self.request_refresh(false);
            changed = true;
        }
        if changed {
            cx.notify();
        }
    }

    fn trigger_chart_reveal(&mut self) {
        self.reveal_start = Instant::now();
        self.last_anim_tick = Instant::now();
    }

    pub fn act(&mut self, action: Action, cx: &mut Context<Self>) {
        match action {
            Action::Period(period) => {
                if self.period != period {
                    self.period = period;
                    self.hovered_chart_idx = None;
                    self.pinned_baseline_idx = None;
                    self.drag_anchor_idx = None;
                    self.selected_range = None;
                    self.hovered_heatmap = None;
                    self.prune_provider_filter();
                    self.trigger_chart_reveal();
                }
            }
            Action::Metric(metric) => {
                if self.metric != metric {
                    self.metric = metric;
                    self.hovered_chart_idx = None;
                    self.pinned_baseline_idx = None;
                    self.drag_anchor_idx = None;
                    self.selected_range = None;
                    self.trigger_chart_reveal();
                }
            }
            Action::ChartStyle(style) => {
                if self.chart_style != style {
                    self.chart_style = style;
                    self.hovered_chart_idx = None;
                    self.trigger_chart_reveal();
                }
            }
            Action::StackBy(stack) => {
                if self.stack_by != stack {
                    self.stack_by = stack;
                    self.trigger_chart_reveal();
                }
            }
            Action::PinBaseline(idx) => {
                self.pinned_baseline_idx = idx;
                if idx.is_some() {
                    self.selected_range = None;
                }
            }
            Action::ClearChartSelection => {
                self.selected_range = None;
                self.drag_anchor_idx = None;
                self.pinned_baseline_idx = None;
            }
            Action::ScrubChart(delta) => {
                if self.last_chart_len > 0 {
                    self.selected_range = None;
                    let max_idx = self.last_chart_len - 1;
                    let next = match self.hovered_chart_idx {
                        Some(cur) => {
                            let signed = cur as isize + delta;
                            signed.clamp(0, max_idx as isize) as usize
                        }
                        None => {
                            if delta < 0 {
                                max_idx
                            } else {
                                0
                            }
                        }
                    };
                    self.hovered_chart_idx = Some(next);
                    self.last_anim_tick = Instant::now();
                }
            }
            Action::HeatmapTab(tab) => {
                self.heatmap_tab = tab;
                self.hovered_heatmap = None;
            }
            Action::ModelSort(sort) => self.model_sort = sort,
            Action::ProjectSort(sort) => self.project_sort = sort,
            Action::SessionSort(sort) => self.session_sort = sort,
            Action::ProviderFilter(provider) => {
                self.provider_filter = provider;
                self.hovered_chart_idx = None;
                self.pinned_baseline_idx = None;
                self.drag_anchor_idx = None;
                self.selected_range = None;
                self.hovered_heatmap = None;
                self.trigger_chart_reveal();
            }
            Action::ProjectFilter(project) => {
                self.project_filter = project;
                self.session_visible_limit = 80;
            }
            Action::DrillProject(project) => {
                self.project_filter = Some(project);
                self.session_visible_limit = 80;
                self.tab = DashboardTab::Sessions;
                self.ensure_wide_layout(cx);
            }
            Action::ToggleModel(key) => {
                self.user_touched_model_expand = true;
                if !self.expanded_models.remove(&key) {
                    self.expanded_models.insert(key);
                }
            }
            Action::ToggleSession(key) => {
                if !self.expanded_sessions.remove(&key) {
                    self.expanded_sessions.insert(key);
                }
            }
            Action::ToggleCompletedSteps(key) => {
                if !self.expanded_completed_steps.remove(&key) {
                    self.expanded_completed_steps.insert(key);
                }
            }
            Action::LoadMoreSessions => {
                self.session_visible_limit = self.session_visible_limit.saturating_add(80);
            }
            Action::SelectTab(tab) => {
                self.confirm_purge = false;
                if matches!(
                    tab,
                    DashboardTab::Presence | DashboardTab::Live | DashboardTab::Budgets
                ) {
                    self.presence.reload_from_disk();
                }
                if matches!(
                    tab,
                    DashboardTab::Projects
                        | DashboardTab::Sessions
                        | DashboardTab::Live
                        | DashboardTab::Budgets
                ) {
                    self.ensure_wide_layout(cx);
                }
                self.tab = tab;
            }
            Action::SaveSnapshot => {
                self.confirm_purge = false;
                if let Some(worker) = &self.worker {
                    self.refreshing = true;
                    self.rates_message = None;
                    worker.save_snapshot();
                } else {
                    self.error = Some("The local usage worker is unavailable.".into());
                }
            }
            Action::PurgeArchive => {
                if !self.confirm_purge {
                    self.confirm_purge = true;
                } else {
                    self.confirm_purge = false;
                    if let Some(worker) = &self.worker {
                        self.refreshing = true;
                        self.rates_message = None;
                        worker.purge_archive();
                    } else {
                        self.error = Some("The local usage worker is unavailable.".into());
                    }
                }
            }
            Action::SetDualPresence(enabled) => {
                self.presence.set_dual_presence(enabled);
            }
            Action::AddPriorityProvider(provider) => {
                self.presence.add_priority(provider);
            }
            Action::RemovePriorityProvider(provider) => {
                self.presence.remove_priority(provider);
            }
            Action::MovePriorityProvider(provider, delta) => {
                self.presence.move_priority(provider, delta);
            }
            Action::ClearPriorityProviders => {
                self.presence.clear_priority();
            }
            Action::OpenPresenceConfig => {
                self.pinned = true;
                self.presence.open_config();
            }
            Action::ReloadPresenceConfig => {
                self.presence.reload_from_disk();
                if self.presence.error.is_none() {
                    self.presence.notice = Some("Reloaded config.toml.".into());
                }
            }
            Action::ToggleNotifyOnComplete => {
                self.presence.toggle_notify_on_complete();
            }
            Action::SetBudget(slot, usd) => {
                self.presence.set_budget(slot, usd);
            }
            Action::AddSubscription(plan) => {
                self.presence.add_subscription(plan);
            }
            Action::RemoveSubscription(plan) => {
                self.presence.remove_subscription(&plan);
            }
            Action::OpenWorkbench => {
                if let Err(err) = show_workbench() {
                    self.error = Some(format!("Could not open Workbench: {err}"));
                }
            }
            Action::ToggleLayout => {
                if self.workbench {
                    return;
                }
                self.layout = match self.layout {
                    LayoutMode::Compact => LayoutMode::Wide,
                    LayoutMode::Wide => LayoutMode::Compact,
                };
                let center = self.layout == LayoutMode::Wide;
                if center {
                    self.maybe_auto_expand_wide();
                }
                let (w, h) = self.layout.dimensions();
                cx.foreground_executor()
                    .spawn(async move {
                        Placement::resize_active_window(w, h, center);
                    })
                    .detach();
            }
            Action::Refresh => self.request_refresh(true),
            Action::Close => cx.quit(),
            Action::Info => self.info_open = !self.info_open,
            Action::Rates => {
                self.pinned = true;
                if let Some(worker) = &self.worker {
                    worker.edit_rates();
                }
            }
            Action::Pin => self.pinned = !self.pinned,
        }
        cx.notify();
    }

    fn ensure_wide_layout(&mut self, cx: &mut Context<Self>) {
        if self.workbench || self.layout == LayoutMode::Wide {
            return;
        }
        self.layout = LayoutMode::Wide;
        self.maybe_auto_expand_wide();
        let (w, h) = self.layout.dimensions();
        cx.foreground_executor()
            .spawn(async move {
                Placement::resize_active_window(w, h, true);
            })
            .detach();
    }

    pub fn act_with_window(
        &mut self,
        action: Action,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.act(action, cx);
    }
}

impl Render for Dashboard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let header = self.render_header(cx);
        let (body, footer) = self.render_shell(window, cx);

        let mut root = div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(self.display_theme().tint(BG_CANVAS, 3)))
            .overflow_hidden()
            .text_color(rgb(TEXT_PRIMARY))
            .font_family(FONT_UI)
            .text_size(px(13.))
            .track_focus(&self.focus);
        if !self.workbench {
            root = root
                .border_1()
                .border_color(rgba(BORDER_OUTER))
                .rounded(px(8.));
        }
        root.on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
            let mods = &event.keystroke.modifiers;
            if mods.control || mods.alt || mods.platform {
                return;
            }
            if this.handle_theme_key(&event.keystroke.key, cx) {
                return;
            }
            match event.keystroke.key.as_str() {
                "escape" => {
                    if this.confirm_purge {
                        this.confirm_purge = false;
                        cx.notify();
                    } else if this.tab == DashboardTab::Sessions && this.project_filter.is_some() {
                        this.act(Action::ProjectFilter(None), cx);
                    } else if this.tab != DashboardTab::Usage {
                        this.act(Action::SelectTab(DashboardTab::Usage), cx);
                    } else if this.selected_range.is_some() || this.pinned_baseline_idx.is_some() {
                        this.act(Action::ClearChartSelection, cx);
                    } else {
                        cx.quit();
                    }
                }
                "left" => this.act(Action::ScrubChart(-1), cx),
                "right" => this.act(Action::ScrubChart(1), cx),
                "1" => this.act(Action::Period(UsagePeriod::Last24h), cx),
                "2" => this.act(Action::Period(UsagePeriod::Week), cx),
                "3" => this.act(Action::Period(UsagePeriod::Month), cx),
                "4" => this.act(Action::Period(UsagePeriod::All), cx),
                "r" => this.act(Action::Refresh, cx),
                "p" => this.act(Action::Pin, cx),
                "w" => this.act_with_window(Action::ToggleLayout, window, cx),
                "c" => this.act(Action::ChartStyle(toggle_chart_style(this.chart_style)), cx),
                _ => {}
            }
        }))
        .child(header)
        .child(body)
        .child(footer)
        .when_some(self.theme_picker.as_ref(), |root, picker| {
            root.child(self.render_theme_picker(picker, cx))
        })
    }
}
