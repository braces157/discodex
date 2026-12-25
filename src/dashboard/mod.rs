//! The main window: Live, Usage, Projects, Discord and Settings.
mod city;
mod discord_tab;
mod flow;
mod format;
mod hud;
mod live_tab;
mod model;
mod pixels;
mod presence;
mod projects_tab;
mod settings_tab;
mod spring;
mod text_field;
mod theme;
mod ui;
mod usage_tab;
mod window;
mod worker;

use std::{
    cell::{Cell, RefCell},
    collections::{BTreeSet, HashMap},
    io,
    path::PathBuf,
    rc::Rc,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use gpui::{
    AnyElement, App, Application, Bounds, Context, Div, Entity, FocusHandle, Focusable, FontWeight,
    IntoElement, KeyDownEvent, MouseButton, MouseMoveEvent, Pixels, Point, Render, RenderImage,
    ScrollHandle, Stateful, Subscription, Timer, TitlebarOptions, Window,
    WindowBackgroundAppearance, WindowBounds, WindowControlArea, WindowKind, WindowOptions, canvas,
    div, img, point, prelude::*, px, rgb, rgba, size,
};

use self::{
    flow::FlowHover,
    model::{History, Metric, UsageView},
    projects_tab::Order,
    spring::SpringState,
    text_field::{FieldEvent, TextField},
    theme::{Assets, COMPACT_HEIGHT, COMPACT_WIDTH, FONT_UI, WIDE_HEIGHT, WIDE_WIDTH, with_alpha},
    ui::{
        BG, BLOCKED, BODY, Cx, HOVER, INK, INK2, INK3, NEED_STRONG, RAISED_HOVER, banner, icon,
        press, set_keyboard_navigation, set_page_scroll, text_button,
    },
    window::{Placement, acquire_usage_mutex, focus_existing},
    worker::{Update, Worker},
};
use crate::{
    appearance::Theme,
    hud_pet::{self, Animation, Pet},
    live_agents::{self, LiveAgentSnapshot},
    provider,
    usage::{UsageBundle, UsagePeriod, usage_scope_key},
    usage_cache::{self, CacheStamp, CachedUsage, FRESH_CACHE_MAX_AGE_MS},
};

pub use hud::run_hud;
pub use window::{
    close_hud_window, is_hud_open, show, show_presence, show_workbench, signal_hud_peek, spawn_hud,
};

const TITLE_HEIGHT: f32 = 48.;
/// Pages stop growing here so lines and charts stay readable on wide screens.
const PAGE_WIDTH: f32 = 960.;
const TOAST_TIME: Duration = Duration::from_millis(3_500);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tab {
    Live,
    Usage,
    Projects,
    Discord,
    Settings,
}

const TABS: [(Tab, &str); 5] = [
    (Tab::Live, "Live"),
    (Tab::Usage, "Usage"),
    (Tab::Projects, "Projects"),
    (Tab::Discord, "Discord"),
    (Tab::Settings, "Settings"),
];

/// What the command line asked to see first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Start {
    tab: Tab,
    workbench: bool,
    wide: bool,
    pinned: bool,
    recent_projects: bool,
    details_open: bool,
}

impl Start {
    fn from_args(args: impl IntoIterator<Item = String>) -> Self {
        let args: Vec<String> = args.into_iter().collect();
        let has = |name: &str| args.iter().any(|arg| arg == name);
        let tab = if has("--presence") {
            Tab::Discord
        } else if has("--live") {
            Tab::Live
        } else if has("--projects") || has("--sessions") {
            Tab::Projects
        } else {
            Tab::Usage
        };
        Self {
            tab,
            workbench: has("--workbench"),
            wide: ["--wide", "--projects", "--sessions", "--live", "--budgets"]
                .into_iter()
                .any(has),
            pinned: has("--pin"),
            recent_projects: has("--sessions"),
            details_open: has("--budgets"),
        }
    }

    fn size(self) -> (f32, f32) {
        if self.workbench {
            (1140., 820.)
        } else {
            popup_size(self.wide)
        }
    }
}

fn popup_size(wide: bool) -> (f32, f32) {
    if wide {
        (WIDE_WIDTH, WIDE_HEIGHT)
    } else {
        (COMPACT_WIDTH, COMPACT_HEIGHT)
    }
}

pub fn run_standalone() -> Result<(), Box<dyn std::error::Error>> {
    let start = Start::from_args(std::env::args());
    let workbench = start.workbench;
    let Some(_guard) = acquire_usage_mutex(workbench)? else {
        return Ok(());
    };
    let (width, height) = start.size();
    let placement = Placement::initial_for(width, height, workbench || start.wide);
    let error = Arc::new(Mutex::new(None));
    let result = error.clone();
    Application::new().run(move |cx: &mut App| {
        let options = if workbench {
            let bounds = Bounds::centered(None, size(px(width), px(height)), cx);
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Discodex Workbench".into()),
                    appears_transparent: true,
                    ..Default::default()
                }),
                kind: WindowKind::Normal,
                is_movable: true,
                is_resizable: true,
                is_minimizable: true,
                window_background: WindowBackgroundAppearance::Opaque,
                window_min_size: Some(size(px(COMPACT_WIDTH), px(420.))),
                ..Default::default()
            }
        } else {
            let bounds = Bounds::new(
                point(px(40.), px(40.)),
                size(
                    px(placement.width as f32 / placement.scale),
                    px(placement.height as f32 / placement.scale),
                ),
            );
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
            cx.new(|cx| Dashboard::new(window, cx, start))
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

struct Dashboard {
    focus: FocusHandle,
    _subscriptions: [Subscription; 3],
    assets: Assets,
    worker: Option<Worker>,
    presence: presence::PresenceSettingsState,

    tab: Tab,
    workbench: bool,
    wide: bool,
    pinned: bool,
    has_activated: bool,
    window_active: bool,
    system_motion: bool,
    toast: Option<(String, Instant)>,

    live: LiveAgentSnapshot,
    live_path: Option<PathBuf>,
    live_stamp: Option<CacheStamp>,
    live_last_tick: Instant,
    tray_running: bool,

    bundle: Option<UsageBundle>,
    /// Goes up with every new bundle, so derived numbers know when to be rebuilt.
    revision: u64,
    view: Option<((u64, UsagePeriod, usize), Rc<UsageView>)>,
    history: Option<(u64, Rc<History>)>,
    scope_key: String,
    cache_path: Option<PathBuf>,
    cache_generation: u64,
    cache_stamp: Option<CacheStamp>,
    waiting_for_tray: Option<Instant>,
    refreshing: bool,
    last_request: Instant,
    error: Option<String>,

    period: UsagePeriod,
    metric: Metric,
    hovered_column: Option<usize>,
    hovered_agent: Option<usize>,
    pinned_agent: Option<usize>,
    hovered_flow: Option<FlowHover>,
    hovered_map: Option<(usize, usize)>,
    hovered_day: Option<usize>,
    details_open: bool,
    open_model: Option<String>,
    budget_field: Entity<TextField>,
    /// The period whose budget is being typed.
    budget_edit: Option<UsagePeriod>,

    desk: Option<String>,
    hovered_shift: Option<(usize, usize)>,
    all_finished: bool,

    search: Entity<TextField>,
    project: Option<String>,
    hovered_project: Option<usize>,
    open_projects: BTreeSet<String>,
    open_session: Option<String>,
    more_sessions: BTreeSet<String>,
    all_projects: bool,
    order: Order,

    more_agents: bool,
    pose: Animation,
    hovered_alert: Option<usize>,
    confirm_purge: bool,

    started: Instant,
    grown_at: Instant,
    last_frame: Instant,
    pet_x: SpringState,
    pet_y: SpringState,
    pet_room: f32,
    sprites: RefCell<HashMap<SpriteKey, Arc<RenderImage>>>,
    /// Whether the last frame drew something that moves on its own.
    moving: Cell<bool>,
    areas: RefCell<HashMap<&'static str, Rc<Cell<Bounds<Pixels>>>>>,
    scroll: ScrollHandle,
    /// Pointer and page position where a scrollbar drag began.
    scroll_drag: Option<(f32, f32)>,
}

/// Pet, pose and size in device pixels.
type SpriteKey = (&'static str, Animation, u32);

/// Size of a pet on screen after rounding its pixels to whole device pixels.
struct SpriteSize {
    width: f32,
    height: f32,
    unit: f32,
}

impl SpriteSize {
    fn standing(&self, pose: Animation) -> f32 {
        pose.standing_height() as f32 * self.unit
    }
}

impl Dashboard {
    fn new(window: &mut Window, cx: &mut Context<Self>, start: Start) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window);
        let activation = cx.observe_window_activation(window, |this, window, cx| {
            this.window_active = window.is_window_active();
            this.system_motion = window::animations_enabled();
            if this.window_active {
                this.has_activated = true;
            } else if this.has_activated && !this.pinned && !this.workbench {
                cx.quit();
            }
            cx.notify();
        });
        let budget_field = cx.new(|cx| {
            let digits = |character: char| character.is_ascii_digit() || character == '.';
            TextField::new("None", 9, digits, window, cx)
        });
        let search =
            cx.new(|cx| TextField::new("Search projects and models", 60, |_| true, window, cx));
        let budget_events = cx.subscribe(&budget_field, |this, _, event, cx| {
            match event {
                FieldEvent::Changed => this.budget_edit = Some(this.period),
                FieldEvent::Done => this.save_budget(cx),
            }
            cx.notify();
        });
        let search_events = cx.subscribe(&search, |_, _, _, cx| cx.notify());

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
                        Err(error) => (None, Some(format!("Can't start reading usage. {error}"))),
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
                    Some(format!("Can't find the settings folder. {error}")),
                ),
            };
        let live_path = crate::config::AppConfig::path()
            .ok()
            .map(|path| live_agents::live_snapshot_path(&path));
        let live = live_path
            .as_deref()
            .and_then(live_agents::load_live_snapshot_checked)
            .unwrap_or_default();
        let live_stamp = live_path.as_deref().and_then(usage_cache::cache_file_stamp);
        let scroll = ScrollHandle::new();
        set_page_scroll(scroll.clone());

        let now = Instant::now();
        let mut dashboard = Self {
            focus,
            _subscriptions: [activation, budget_events, search_events],
            assets: Assets::load(),
            worker,
            presence: presence::PresenceSettingsState::load(),
            tab: start.tab,
            workbench: start.workbench,
            wide: start.wide,
            pinned: start.pinned,
            has_activated: window.is_window_active(),
            window_active: window.is_window_active(),
            system_motion: window::animations_enabled(),
            toast: None,
            live,
            live_path,
            live_stamp,
            live_last_tick: now,
            tray_running: crate::instance::is_running(),
            bundle: None,
            revision: 0,
            view: None,
            history: None,
            scope_key,
            cache_path,
            cache_generation: 0,
            cache_stamp: stamp,
            waiting_for_tray: None,
            refreshing: false,
            last_request: now,
            error,
            period: UsagePeriod::Week,
            metric: Metric::Cost,
            hovered_column: None,
            hovered_agent: None,
            pinned_agent: None,
            hovered_flow: None,
            hovered_map: None,
            hovered_day: None,
            details_open: start.details_open,
            open_model: None,
            budget_field,
            budget_edit: None,
            desk: None,
            hovered_shift: None,
            all_finished: false,
            search,
            project: None,
            hovered_project: None,
            open_projects: BTreeSet::new(),
            open_session: None,
            more_sessions: BTreeSet::new(),
            all_projects: false,
            order: if start.recent_projects {
                Order::Recent
            } else {
                Order::Biggest
            },
            more_agents: false,
            pose: Animation::Idle,
            hovered_alert: None,
            confirm_purge: false,
            started: now,
            grown_at: now,
            last_frame: now,
            pet_x: SpringState::default(),
            pet_y: SpringState::default(),
            pet_room: 0.,
            sprites: RefCell::default(),
            moving: Cell::new(false),
            areas: RefCell::default(),
            scroll,
            scroll_drag: None,
        };
        if !dashboard.tray_running {
            dashboard.live.active.clear();
        }
        if let Some(cached) = cached {
            let rates_changed = rates_path.as_deref().is_some_and(|path| {
                usage_cache::rates_fingerprint(path) != cached.rates_fingerprint
            });
            let now_ms = crate::now_ms();
            let age_ms = now_ms.saturating_sub(cached.bundle.refreshed_at_ms());
            let hour_rolled = crate::usage::current_hour_start_ms(cached.bundle.refreshed_at_ms())
                != crate::usage::current_hour_start_ms(now_ms);
            dashboard.set_bundle(cached.bundle);
            dashboard.cache_generation = cached.generation;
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
        cx.spawn(async move |this, cx| {
            loop {
                let tick = this.update(cx, |this, cx| {
                    if this.moving.get() && this.motion() {
                        cx.notify();
                    }
                    // The dots running along the wires need more frames than the pets.
                    if this.tab == Tab::Discord {
                        33
                    } else {
                        hud_pet::FRAME_MS
                    }
                });
                let Ok(tick) = tick else { break };
                Timer::after(Duration::from_millis(tick)).await;
            }
        })
        .detach();
        dashboard
    }

    fn set_bundle(&mut self, bundle: UsageBundle) {
        self.bundle = Some(bundle);
        self.revision += 1;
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
        if self.bundle.is_none() {
            self.grown_at = Instant::now();
        }
        self.set_bundle(cached.bundle);
        self.cache_generation = self.cache_generation.max(cached.generation);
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
                self.error = Some("Reading usage stopped. Reopen this window to try again.".into());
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
                if let Some(live) = live_agents::load_live_snapshot_checked(live_path) {
                    self.live = live;
                }
                changed = true;
            }
        }
        if self.live_last_tick.elapsed() >= Duration::from_secs(1) {
            self.live_last_tick = Instant::now();
            let tray_running = crate::instance::is_running();
            changed |= tray_running != self.tray_running;
            self.tray_running = tray_running;
            if !tray_running {
                self.live.active.clear();
            }
            // Clocks on the desks and the Discord card move every second.
            changed |= matches!(self.tab, Tab::Live | Tab::Discord) && !self.live.active.is_empty();
        }
        if self
            .toast
            .as_ref()
            .is_some_and(|(_, shown)| shown.elapsed() >= TOAST_TIME)
        {
            self.toast = None;
            changed = true;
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
                        self.error = Some("Updating usage took too long.".into());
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
                    self.say(result.unwrap_or_else(|error| error));
                    self.refreshing = false;
                    changed = true;
                }
                Update::Rates(result) => {
                    self.say(match result {
                        Ok(()) => "Save the file in Notepad and the costs here update.".to_owned(),
                        Err(error) => error,
                    });
                    changed = true;
                }
            }
        }
        if worker_disconnected {
            self.worker = None;
            if self.error.is_none() {
                self.error = Some("Reading usage stopped. Reopen this window to try again.".into());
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

    fn theme(&self) -> &'static Theme {
        self.presence.config.theme()
    }

    /// The user's pet, or `None` when companions are turned off.
    fn companion(&self) -> Option<&'static Pet> {
        let pet = self.presence.config.hud.resolved_pet(self.theme());
        (pet.id != "off").then_some(pet)
    }

    /// Whether things may move: the user allows it here and in Windows, and is looking.
    fn motion(&self) -> bool {
        self.presence.config.animate_window && self.window_active && self.system_motion
    }

    fn say(&mut self, message: impl Into<String>) {
        self.toast = Some((message.into(), Instant::now()));
    }

    fn select_tab(&mut self, tab: Tab, cx: &mut Cx<'_>) {
        if self.tab == tab {
            return;
        }
        self.confirm_purge = false;
        self.tab = tab;
        self.grown_at = Instant::now();
        self.pet_room = 0.;
        self.scroll.set_offset(point(px(0.), px(0.)));
        if matches!(tab, Tab::Discord | Tab::Settings) {
            self.presence.reload_from_disk();
        }
        cx.notify();
    }

    fn set_period(&mut self, period: UsagePeriod, cx: &mut Cx<'_>) {
        if self.period != period {
            self.save_budget(cx);
            self.period = period;
            self.hovered_column = None;
            self.hovered_flow = None;
            self.hovered_project = None;
            self.grown_at = Instant::now();
            self.pet_room = 0.;
            cx.notify();
        }
    }

    fn set_metric(&mut self, metric: Metric, cx: &mut Cx<'_>) {
        self.metric = metric;
        self.grown_at = Instant::now();
        cx.notify();
    }

    fn usage_view(&mut self, room: f32) -> Option<Rc<UsageView>> {
        let hours = if room >= 640. { 1 } else { 2 };
        let key = (self.revision, self.period, hours);
        if let Some((cached, view)) = &self.view
            && *cached == key
        {
            return Some(view.clone());
        }
        let agents = self.history()?.agents.clone();
        let bundle = self.bundle.as_ref()?;
        let view = Rc::new(UsageView::build(bundle, agents, self.period, hours));
        self.view = Some((key, view.clone()));
        Some(view)
    }

    fn history(&mut self) -> Option<Rc<History>> {
        if let Some((revision, history)) = &self.history
            && *revision == self.revision
        {
            return Some(history.clone());
        }
        let history = Rc::new(History::build(self.bundle.as_ref()?));
        self.history = Some((self.revision, history.clone()));
        Some(history)
    }

    fn budget(&self) -> Option<(&'static str, Option<f64>)> {
        self.presence.budget(self.period)
    }

    /// The limit being typed right now. `Some(None)` means the field was emptied.
    fn budget_draft(&self, cx: &App) -> Option<Option<f64>> {
        (self.budget_edit == Some(self.period))
            .then(|| parse_budget(self.budget_field.read(cx).text()))
    }

    fn save_budget(&mut self, cx: &App) {
        if let Some(period) = self.budget_edit.take() {
            let limit = parse_budget(self.budget_field.read(cx).text());
            self.presence.set_budget(period, limit);
        }
    }

    /// Shows the saved limit unless the user is typing a new one.
    fn sync_budget_field(&mut self, window: &Window, cx: &mut Cx<'_>) {
        let Some((_, saved)) = self.budget() else {
            return;
        };
        let text = saved.map(|limit| limit.to_string()).unwrap_or_default();
        let field = self.budget_field.read(cx);
        let focused = field.focus_handle(cx).is_focused(window);
        if self.budget_edit.is_none() && !focused && field.text() != text {
            self.budget_field
                .update(cx, |field, cx| field.set_text(text, cx));
        }
    }

    /// Notepad takes the focus, which would otherwise close the popup.
    fn edit_prices(&mut self) {
        self.pinned = true;
        match &self.worker {
            Some(worker) => worker.edit_rates(),
            None => self.say("Can't open the price list right now."),
        }
    }

    fn run_archive_action(&mut self, action: fn(&Worker)) {
        self.confirm_purge = false;
        if let Some(worker) = &self.worker {
            self.refreshing = true;
            action(worker);
        } else {
            self.say("Can't reach the saved history right now.");
        }
    }

    fn toggle_wide(&mut self, cx: &mut Cx<'_>) {
        if self.workbench {
            return;
        }
        self.wide = !self.wide;
        let wide = self.wide;
        let (width, height) = popup_size(wide);
        cx.foreground_executor()
            .spawn(async move { Placement::resize_active_window(width, height, wide) })
            .detach();
    }

    fn open_full_window(&mut self) {
        if let Err(error) = show_workbench() {
            self.say(format!("Couldn't open the full window. {error}"));
        }
    }

    fn sprite_size(&self, zoom: f32, window: &Window) -> SpriteSize {
        let scale = window.scale_factor();
        let unit = (zoom * scale).round().max(1.) / scale;
        SpriteSize {
            width: hud_pet::WIDTH as f32 * unit,
            height: hud_pet::HEIGHT as f32 * unit,
            unit,
        }
    }

    fn sprite(&self, pet: &Pet, pose: Animation, zoom: f32, moves: bool, window: &Window) -> Div {
        let size_on_screen = self.sprite_size(zoom, window);
        let scale = window.scale_factor();
        let pixels = (size_on_screen.unit * scale).round() as u32;
        let image = {
            let mut sprites = self.sprites.borrow_mut();
            match sprites.get(&(pet.id, pose, pixels)) {
                Some(image) => Some(image.clone()),
                None => pet.pose(pose, pixels).inspect(|image| {
                    sprites.insert((pet.id, pose, pixels), image.clone());
                }),
            }
        };
        let frame = if moves && self.motion() {
            (self.started.elapsed().as_millis() as u64 / hud_pet::FRAME_MS) as usize
                % hud_pet::FRAMES
        } else {
            0
        };
        self.moving.set(self.moving.get() || moves);
        let (width, height) = (size_on_screen.width, size_on_screen.height);
        div().flex_none().w(px(width)).h(px(height)).child(
            canvas(
                |_, _, _| {},
                move |bounds, (), window, _| {
                    let Some(image) = image else { return };
                    let snap = |value: Pixels| px((f32::from(value) * scale).round() / scale);
                    let origin = point(snap(bounds.left()), snap(bounds.top()));
                    let area = Bounds::new(origin, size(px(width), px(height)));
                    let _ = window.paint_image(area, Default::default(), image, frame, false);
                },
            )
            .size_full(),
        )
    }

    /// A box that reports where the pointer is inside it, or `None` once it leaves.
    /// `hover` returns whether anything changed.
    fn pointer_area(
        &self,
        id: &'static str,
        width: f32,
        height: f32,
        cx: &mut Cx<'_>,
        hover: impl Fn(&mut Self, Option<Point<f32>>) -> bool + 'static,
    ) -> Stateful<Div> {
        let area = self.areas.borrow_mut().entry(id).or_default().clone();
        let measured = area.clone();
        let hover = Rc::new(hover);
        let leave = hover.clone();
        div()
            .id(id)
            .relative()
            .flex_none()
            .w(px(width))
            .h(px(height))
            .child(
                canvas(move |bounds, _, _| measured.set(bounds), |_, (), _, _| {})
                    .absolute()
                    .size_full(),
            )
            .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                let bounds = area.get();
                let at = Point {
                    x: f32::from(event.position.x - bounds.left()),
                    y: f32::from(event.position.y - bounds.top()),
                };
                if hover(this, Some(at)) {
                    cx.notify();
                }
            }))
            .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                if !over && leave(this, None) {
                    cx.notify();
                }
            }))
    }

    fn text_field_focused(&self, window: &Window, cx: &App) -> bool {
        [&self.budget_field, &self.search]
            .into_iter()
            .any(|field| field.focus_handle(cx).is_focused(window))
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Cx<'_>) {
        let keys = &event.keystroke;
        let modifiers = keys.modifiers;
        let key = keys.key.as_str();
        if key == "tab" && !modifiers.alt && !modifiers.platform {
            if modifiers.control {
                let at = TABS.iter().position(|(tab, _)| *tab == self.tab);
                let step = if modifiers.shift { TABS.len() - 1 } else { 1 };
                let next = (at.unwrap_or_default() + step) % TABS.len();
                self.select_tab(TABS[next].0, cx);
            } else {
                set_keyboard_navigation(true);
                if modifiers.shift {
                    window.focus_prev();
                } else {
                    window.focus_next();
                }
                cx.notify();
            }
            return;
        }
        if modifiers.control && !modifiers.alt {
            if let Some((tab, _)) = key
                .parse::<usize>()
                .ok()
                .and_then(|number| TABS.get(number.checked_sub(1)?))
            {
                self.select_tab(*tab, cx);
            }
            return;
        }
        if modifiers.alt || modifiers.platform {
            return;
        }
        if key == "escape" {
            self.on_escape(window, cx);
            return;
        }
        if self.text_field_focused(window, cx) {
            return;
        }
        match key {
            "1" => self.set_period(UsagePeriod::Last24h, cx),
            "2" => self.set_period(UsagePeriod::Week, cx),
            "3" => self.set_period(UsagePeriod::Month, cx),
            "4" => self.set_period(UsagePeriod::All, cx),
            "r" => self.refresh_now(),
            "p" if !self.workbench => self.pinned = !self.pinned,
            "w" => self.toggle_wide(cx),
            "t" => self.select_tab(Tab::Settings, cx),
            "up" => self.scroll_by(-60.),
            "down" => self.scroll_by(60.),
            "pageup" => self.scroll_by(-f32::from(self.scroll.bounds().size.height) * 0.9),
            "pagedown" => self.scroll_by(f32::from(self.scroll.bounds().size.height) * 0.9),
            "home" => self.scroll_by(f32::MIN / 2.),
            "end" => self.scroll_by(f32::MAX / 2.),
            _ => return,
        }
        cx.notify();
    }

    /// Steps back one thing at a time, and closes the popup when nothing is left.
    fn on_escape(&mut self, window: &mut Window, cx: &mut Cx<'_>) {
        if self.text_field_focused(window, cx) {
            self.budget_edit = None;
            let search = self.search.clone();
            search.update(cx, |field, cx| field.set_text("", cx));
            self.focus.focus(window);
        } else if self.confirm_purge {
            self.confirm_purge = false;
        } else if self.pinned_agent.take().is_some() || self.workbench {
            // Pressing Escape should never close a full window.
        } else {
            cx.quit();
        }
        cx.notify();
    }

    fn refresh_now(&mut self) {
        self.request_refresh(true);
    }

    fn scroll_by(&self, amount: f32) {
        let limit = f32::from(self.scroll.max_offset().height);
        let at = -f32::from(self.scroll.offset().y);
        let next = (at + amount).clamp(0., limit.max(0.));
        self.scroll.set_offset(point(px(0.), px(-next)));
    }

    fn title_bar(
        &self,
        narrow: bool,
        window: &Window,
        cx: &mut Cx<'_>,
    ) -> impl IntoElement + use<> {
        let accent = self.theme().accent;
        let waiting = self
            .live
            .active
            .iter()
            .any(|agent| agent.phase == "Needs input");
        let active = self.live.active.len();
        let drag = |element: Div| element.window_control_area(WindowControlArea::Drag);

        let mut tabs = div().flex().h_full();
        for (index, (tab, label)) in TABS.into_iter().enumerate() {
            let selected = self.tab == tab;
            let button = div()
                .id(("tab", index))
                .relative()
                .h_full()
                .px(px(if narrow { 9. } else { 12. }))
                .flex()
                .items_center()
                .gap(px(6.))
                .text_size(px(BODY))
                .whitespace_nowrap()
                .text_color(rgb(if selected { INK } else { INK2 }))
                .when(selected, |tab| tab.font_weight(FontWeight::SEMIBOLD))
                .hover(|style| style.text_color(rgb(INK)))
                .child(label)
                .when(tab == Tab::Live && waiting, |tab| {
                    tab.child(div().size(px(8.)).rounded_full().bg(rgb(NEED_STRONG)))
                })
                .when(tab == Tab::Live && !waiting && active > 0, |tab| {
                    tab.child(
                        div()
                            .font_weight(FontWeight::NORMAL)
                            .text_color(rgb(INK3))
                            .child(active.to_string()),
                    )
                })
                .when(selected, |tab| {
                    tab.child(
                        div()
                            .absolute()
                            .bottom_0()
                            .left(px(10.))
                            .right(px(10.))
                            .h(px(2.))
                            .rounded(px(2.))
                            .bg(rgb(accent)),
                    )
                });
            tabs = tabs.child(press(button, cx, move |this, cx| this.select_tab(tab, cx)));
        }

        div()
            .flex_none()
            .h(px(TITLE_HEIGHT))
            .flex()
            .items_center()
            .border_b_1()
            .border_color(rgba(ui::LINE))
            .child(
                drag(div())
                    .h_full()
                    .pl(px(16.))
                    .pr(px(if narrow { 6. } else { 10. }))
                    .flex()
                    .items_center()
                    .child(img(self.assets.brand.clone()).size(px(20.))),
            )
            .child(tabs)
            .child(drag(div()).flex_1().h_full())
            .map(|bar| {
                if self.workbench {
                    let grow = if window.is_maximized() {
                        "\u{E923}"
                    } else {
                        "\u{E922}"
                    };
                    bar.child(caption_button("\u{E921}", WindowControlArea::Min))
                        .child(caption_button(grow, WindowControlArea::Max))
                        .child(caption_button("\u{E8BB}", WindowControlArea::Close))
                } else {
                    bar.child(popup_button(
                        "open-full",
                        "\u{E8A7}",
                        false,
                        cx,
                        |this, _| {
                            this.open_full_window();
                        },
                    ))
                    .child(popup_button(
                        "pin",
                        if self.pinned { "\u{E840}" } else { "\u{E718}" },
                        self.pinned,
                        cx,
                        |this, _| this.pinned = !this.pinned,
                    ))
                    .child(popup_button("close", "\u{E8BB}", false, cx, |_, cx| {
                        cx.quit()
                    }))
                    .child(div().w(px(6.)).flex_none())
                }
            })
    }

    fn problems(&self, cx: &mut Cx<'_>) -> impl IntoElement + use<> {
        let usage = self
            .error
            .clone()
            .filter(|_| self.bundle.is_some() || self.tab != Tab::Usage);
        div()
            .children(usage.map(|error| {
                banner(error, BLOCKED).child(text_button("retry", "Try again", cx, |this, _| {
                    this.refresh_now();
                }))
            }))
            .children(self.presence.error.clone().map(|error| {
                banner(error, BLOCKED).child(text_button(
                    "fix",
                    "Open settings file",
                    cx,
                    |this, _| {
                        this.open_settings_file();
                    },
                ))
            }))
    }

    fn open_settings_file(&mut self) {
        self.pinned = true;
        self.presence.open_config();
    }

    fn scrollbar(&self, cx: &mut Cx<'_>) -> Option<impl IntoElement + use<>> {
        let view = f32::from(self.scroll.bounds().size.height);
        let hidden = f32::from(self.scroll.max_offset().height);
        if view <= 0. || hidden <= 1. {
            return None;
        }
        let track = view - 8.;
        let thumb = (track * view / (view + hidden)).max(36.);
        let at = (-f32::from(self.scroll.offset().y) / hidden).clamp(0., 1.);
        let held = self.scroll_drag.is_some();
        Some(
            div()
                .id("scrollbar")
                .group("scrollbar")
                .absolute()
                .right_0()
                .top(px(4. + at * (track - thumb)))
                .w(px(12.))
                .h(px(thumb))
                .flex()
                .justify_center()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, event: &gpui::MouseDownEvent, _, cx| {
                        let page = f32::from(this.scroll.offset().y);
                        this.scroll_drag = Some((f32::from(event.position.y), page));
                        cx.stop_propagation();
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .h_full()
                        .w(px(5.))
                        .rounded_full()
                        .bg(rgba(if held { 0xFFFFFF60 } else { 0xFFFFFF26 }))
                        .group_hover("scrollbar", |style| style.bg(rgba(0xFFFFFF50))),
                ),
        )
    }

    fn drag_scrollbar(&mut self, event: &MouseMoveEvent, cx: &mut Cx<'_>) {
        let Some((from, page)) = self.scroll_drag else {
            return;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            self.scroll_drag = None;
            cx.notify();
            return;
        }
        let view = f32::from(self.scroll.bounds().size.height);
        let hidden = f32::from(self.scroll.max_offset().height);
        let track = view - 8.;
        let thumb = (track * view / (view + hidden)).max(36.);
        let moved = (f32::from(event.position.y) - from) / (track - thumb).max(1.) * hidden;
        self.scroll
            .set_offset(point(px(0.), px((page - moved).clamp(-hidden, 0.))));
        cx.notify();
    }

    fn toast(&self) -> Option<impl IntoElement + use<>> {
        let (message, _) = self.toast.as_ref()?;
        Some(
            div()
                .absolute()
                .bottom(px(18.))
                .w_full()
                .flex()
                .justify_center()
                .child(
                    div()
                        .max_w(px(460.))
                        .px(px(14.))
                        .py(px(8.))
                        .rounded(px(10.))
                        .bg(rgb(RAISED_HOVER))
                        .border_1()
                        .border_color(rgba(with_alpha(INK, 0x22)))
                        .shadow_lg()
                        .text_size(px(13.))
                        .line_height(px(19.))
                        .child(message.clone()),
                ),
        )
    }
}

fn parse_budget(text: &str) -> Option<f64> {
    text.trim()
        .parse::<f64>()
        .ok()
        .filter(|limit| limit.is_finite() && *limit > 0.)
}

fn caption_button(glyph: &'static str, area: WindowControlArea) -> impl IntoElement {
    let closes = area == WindowControlArea::Close;
    div()
        .id(glyph)
        .window_control_area(area)
        .w(px(46.))
        .h_full()
        .flex()
        .items_center()
        .justify_center()
        .hover(move |style| style.bg(rgba(if closes { 0xC42B1CFF } else { HOVER })))
        .child(icon(glyph, 10., INK2))
}

fn popup_button(
    id: &'static str,
    glyph: &'static str,
    on: bool,
    cx: &mut Cx<'_>,
    action: impl Fn(&mut Dashboard, &mut Cx<'_>) + 'static,
) -> Stateful<Div> {
    press(
        div()
            .id(id)
            .size(px(32.))
            .flex_none()
            .rounded(px(8.))
            .flex()
            .items_center()
            .justify_center()
            .when(on, |button| button.bg(rgba(0xFFFFFF14)))
            .hover(|style| style.bg(rgba(0xFFFFFF14)))
            .child(icon(glyph, 13., if on { INK } else { INK2 })),
        cx,
        action,
    )
}

impl Render for Dashboard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.moving.set(false);
        self.sync_budget_field(window, cx);
        let width = f32::from(window.viewport_size().width);
        let narrow = width < 620.;
        let room = (width - 48.).clamp(240., PAGE_WIDTH);
        let page = match self.tab {
            Tab::Live => self.live_page(room, window, cx),
            Tab::Usage => self.usage_page(room, window, cx),
            Tab::Projects => self.projects_page(room, window, cx),
            Tab::Discord => self.discord_page(room, window, cx),
            Tab::Settings => self.settings_page(room, window, cx),
        };
        let content: AnyElement = div()
            .w(px(room))
            .flex_none()
            .child(self.problems(cx))
            .child(page)
            .into_any_element();
        div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(rgb(BG))
            .overflow_hidden()
            .text_color(rgb(INK))
            .font_family(FONT_UI)
            .text_size(px(BODY))
            .track_focus(&self.focus)
            .when(!self.workbench, |root| {
                root.border_1()
                    .border_color(rgba(theme::BORDER_OUTER))
                    .rounded(px(8.))
            })
            .on_key_down(cx.listener(Self::on_key))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    set_keyboard_navigation(false);
                    if this.text_field_focused(window, cx) {
                        this.focus.focus(window);
                    }
                }),
            )
            .on_mouse_move(cx.listener(|this, event, _, cx| this.drag_scrollbar(event, cx)))
            .child(self.title_bar(narrow, window, cx))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .id("page")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .flex()
                            .flex_col()
                            .items_center()
                            .pt(px(22.))
                            .pb(px(30.))
                            .child(content),
                    )
                    .children(self.scrollbar(cx)),
            )
            .children(self.toast())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start(args: &[&str]) -> Start {
        Start::from_args(args.iter().map(|arg| (*arg).to_owned()))
    }

    #[test]
    fn every_documented_flag_still_opens_the_right_page() {
        assert_eq!(start(&["--usage"]).tab, Tab::Usage);
        assert!(!start(&["--usage"]).wide);
        assert_eq!(start(&["--usage", "--presence"]).tab, Tab::Discord);
        assert_eq!(start(&["--live"]).tab, Tab::Live);
        assert_eq!(start(&["--projects"]).tab, Tab::Projects);
        let sessions = start(&["--sessions"]);
        assert!(sessions.tab == Tab::Projects && sessions.recent_projects && sessions.wide);
        let budgets = start(&["--budgets", "--pin"]);
        assert!(budgets.tab == Tab::Usage && budgets.details_open && budgets.pinned);
        assert_eq!(start(&["--workbench"]).size(), (1140., 820.));
        assert_eq!(start(&["--wide"]).size(), popup_size(true));
    }

    #[test]
    fn budgets_ignore_text_that_is_not_an_amount() {
        assert_eq!(parse_budget(" 1200.50 "), Some(1200.5));
        for text in ["", "0", ".", "1.2.3"] {
            assert_eq!(parse_budget(text), None, "{text}");
        }
    }
}
