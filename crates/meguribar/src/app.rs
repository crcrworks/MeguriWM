//! `meguribar run`: the AppKit process that ties every subsystem together
//! (`docs/design/bar.md` §2.2, §3, §5, §6, §7).
//!
//! The main thread only lays out and draws. Lua, IPC, providers, `bar.exec`
//! and icon loading run on their own threads and reach the main thread
//! through [`MainWaker`], which coalesces whatever arrived into a single
//! `DispatchQueue::main()` block until that block has run.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, PoisonError};

use block2::RcBlock;
use dispatch2::{DispatchObject, DispatchQueue, DispatchRetained, DispatchSource};
use meguri_ipc::ReserveEntryDto;
use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSEvent, NSEventModifierFlags, NSEventType,
};
use objc2_foundation::NSPoint;

use crate::cli::RunArgs;
use crate::layout::{self, ComputedLayout};
use crate::lua::{self, Limits, LuaMsg, LuaRuntime, RuntimeHost, RuntimeOptions};
use crate::model::{
    BarConfig, BarSnapshot, Color, Edges, ExecRequest, FontSpec, MonitorInfo, MonitorRoot,
    NodeKind, ProviderEvent, ProviderKind, StatsIntervals, UiNode, WmCommand,
};
use crate::providers::{ExecRunner, ProviderManager};
use crate::render::{CoreTextMeasurer, IconCache, PanelRenderer};
use crate::window::{
    AppObservers, BarWindow, BarWindowHandlers, PointerMonitor, enumerate_monitors, fade_applies,
    low_power_mode_enabled, reduce_transparency_enabled,
};
use crate::wm::WmClient;

/// The reservation key MeguriWM files this bar's insets under.
pub const RESERVE_KEY: &str = "meguribar";

/// Widget id of the error banner node; Lua never hands this one out.
pub const ERROR_BANNER_WIDGET: u64 = u64::MAX;
pub const ERROR_BANNER_KEY: &str = "__meguribar_error";
const ERROR_BANNER_MAX_CHARS: usize = 120;

pub fn run(args: RunArgs) -> i32 {
    let Some(mtm) = MainThreadMarker::new() else {
        eprintln!("meguribar: run must start on the main thread");
        return 1;
    };
    let source = match lua::resolve_config_path(args.config.as_deref()) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("meguribar: {e}");
            return 1;
        }
    };

    let app = NSApplication::sharedApplication(mtm);
    // Never `activate`: the bar must not take focus from the frontmost app.
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);

    let (monitors, primary_height) = enumerate_monitors(mtm);

    let waker = Arc::new(MainWaker::default());
    let forward = Arc::new(LuaForward::default());

    let icons = {
        let waker = Arc::clone(&waker);
        Arc::new(IconCache::new(Arc::new(move || waker.icons_ready())))
    };

    let wm = {
        let forward = Arc::clone(&forward);
        match WmClient::spawn(args.socket.clone(), move |u| {
            forward.send(LuaMsg::WmUpdate(u));
        }) {
            Ok(c) => Arc::new(c),
            Err(e) => {
                eprintln!("meguribar: ipc thread: {e}");
                return 1;
            }
        }
    };

    let providers = {
        let forward = Arc::clone(&forward);
        let waker = Arc::clone(&waker);
        Arc::new(Mutex::new(ProviderManager::new(move |ev| {
            if let ProviderEvent::Battery { low_power_mode, .. } = ev {
                waker.low_power_mode(low_power_mode);
            }
            forward.send(LuaMsg::ProviderEvent(ev));
        })))
    };

    let exec = {
        let forward = Arc::clone(&forward);
        match ExecRunner::spawn(move |r| forward.send(LuaMsg::ExecResult(r))) {
            Ok(r) => Arc::new(r),
            Err(e) => {
                eprintln!("meguribar: exec thread: {e}");
                return 1;
            }
        }
    };

    let host = AppHost {
        waker: Arc::clone(&waker),
        wm: Arc::clone(&wm),
        providers: Arc::clone(&providers),
        exec: Arc::clone(&exec),
    };
    let runtime = match LuaRuntime::start(
        source,
        host,
        RuntimeOptions {
            watch: true,
            limits: Limits::default(),
            monitors: monitors.clone(),
        },
    ) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("meguribar: lua thread: {e}");
            return 1;
        }
    };
    let lua_tx = runtime.sender();
    forward.connect(lua_tx.clone());

    let state = Rc::new(RefCell::new(AppState {
        mtm,
        waker: Arc::clone(&waker),
        icons,
        measurer: CoreTextMeasurer::new(),
        lua_tx,
        wm: Arc::clone(&wm),
        monitors,
        primary_height,
        primary_height_cell: Rc::new(Cell::new(primary_height)),
        windows: HashMap::new(),
        last_snapshot: None,
        last_reserves: None,
        reduce_transparency: reduce_transparency_enabled(),
        low_power_mode: low_power_mode_enabled(),
        pointer_monitor: None,
    }));
    APP.with(|a| *a.borrow_mut() = Some(Rc::clone(&state)));
    // Whatever the threads above sent before the state existed. A block they
    // queued meanwhile finds nothing left and only clears `scheduled`.
    flush_main();

    let observers = AppObservers::new(
        mtm,
        || handle(MainEvent::ScreensChanged),
        |reduce| handle(MainEvent::Accessibility(reduce)),
        |on| handle(MainEvent::LowPower(on)),
        // `terminate:` exits right after this notification, without
        // returning from `run`: tear down here or `bar.exec` children and
        // the IPC connection are left behind.
        run_teardown,
    );
    let signals = install_signal_handlers(&waker);
    TEARDOWN.with(|t| {
        *t.borrow_mut() = Some(Teardown {
            signals,
            state,
            runtime,
            forward,
            providers,
            exec,
            wm,
        });
    });

    app.run();

    run_teardown();
    drop(observers);
    0
}

/// Everything `run` must shut down, in [`Teardown::run`] order. Kept in a
/// thread-local so both a normal return from `run` (signals) and
/// `NSApplicationWillTerminateNotification` (AppleScript `quit`, logout)
/// can run it, whichever comes first.
struct Teardown {
    signals: SignalSources,
    state: Rc<RefCell<AppState>>,
    runtime: LuaRuntime,
    forward: Arc<LuaForward>,
    providers: Arc<Mutex<ProviderManager>>,
    exec: Arc<ExecRunner>,
    wm: Arc<WmClient>,
}

thread_local! {
    static TEARDOWN: RefCell<Option<Teardown>> = const { RefCell::new(None) };
}

fn run_teardown() {
    if let Some(t) = TEARDOWN.with(|t| t.borrow_mut().take()) {
        t.run();
    }
}

impl Teardown {
    /// Front to back: nothing on the main thread may call into the threads
    /// after they are gone.
    fn run(self) {
        let Self {
            signals,
            state,
            runtime,
            forward,
            providers,
            exec,
            wm,
        } = self;
        drop(signals);
        APP.with(|a| a.borrow_mut().take());
        // Only busy if AppKit terminated from inside a frame; the windows go
        // with the process then.
        if let Ok(mut s) = state.try_borrow_mut() {
            s.pointer_monitor = None;
            for (_, mut surface) in s.windows.drain() {
                surface.renderer.detach();
                surface.window.hide();
            }
        }
        // Blocks still queued on the main queue find no state and do nothing.
        drop(state);
        runtime.shutdown();
        forward.disconnect();
        drop(providers);
        drop(exec);
        // Closing the socket lets MeguriWM keep the reservation for `linger_ms`.
        drop(wm);
    }
}

// ---------------------------------------------------------------------------
// Cross-thread plumbing
// ---------------------------------------------------------------------------

#[derive(Default)]
struct PendingMain {
    latest_snapshot: Option<BarSnapshot>,
    icons_dirty: bool,
    low_power_mode: Option<bool>,
    shutdown_requested: bool,
}

/// Coalesces updates from other threads into at most one main-queue block
/// in flight, so a burst of snapshots costs one layout pass (§2.2).
#[derive(Default)]
struct MainWaker {
    pending: Mutex<PendingMain>,
    scheduled: AtomicBool,
}

impl MainWaker {
    fn update(&self, f: impl FnOnce(&mut PendingMain)) {
        f(&mut self.pending.lock().unwrap_or_else(PoisonError::into_inner));
        self.schedule();
    }

    fn push_snapshot(&self, s: BarSnapshot) {
        self.update(|p| p.latest_snapshot = Some(s));
    }

    fn icons_ready(&self) {
        self.update(|p| p.icons_dirty = true);
    }

    fn low_power_mode(&self, on: bool) {
        self.update(|p| p.low_power_mode = Some(on));
    }

    fn request_shutdown(&self) {
        self.update(|p| p.shutdown_requested = true);
    }

    fn schedule(&self) {
        if !self.scheduled.swap(true, Ordering::AcqRel) {
            DispatchQueue::main().exec_async(flush_main);
        }
    }

    fn take(&self) -> PendingMain {
        // Cleared before taking, so an update racing with this flush
        // schedules the next one instead of being lost.
        self.scheduled.store(false, Ordering::Release);
        std::mem::take(&mut *self.pending.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

/// Messages for the Lua thread from threads that start before it does:
/// buffered until [`Self::connect`], then sent straight through.
#[derive(Default)]
struct LuaForward {
    inner: Mutex<ForwardState>,
}

#[derive(Default)]
enum ForwardState {
    #[default]
    Buffering,
    Buffered(Vec<LuaMsg>),
    Live(Sender<LuaMsg>),
    Closed,
}

impl LuaForward {
    fn send(&self, msg: LuaMsg) {
        let mut s = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        match &mut *s {
            ForwardState::Live(tx) => {
                let _ = tx.send(msg);
            }
            ForwardState::Buffered(v) => v.push(msg),
            ForwardState::Buffering => *s = ForwardState::Buffered(vec![msg]),
            ForwardState::Closed => {}
        }
    }

    fn connect(&self, tx: Sender<LuaMsg>) {
        let mut s = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if let ForwardState::Buffered(v) = std::mem::take(&mut *s) {
            for m in v {
                let _ = tx.send(m);
            }
        }
        *s = ForwardState::Live(tx);
    }

    fn disconnect(&self) {
        *self.inner.lock().unwrap_or_else(PoisonError::into_inner) = ForwardState::Closed;
    }
}

struct AppHost {
    waker: Arc<MainWaker>,
    wm: Arc<WmClient>,
    providers: Arc<Mutex<ProviderManager>>,
    exec: Arc<ExecRunner>,
}

impl AppHost {
    fn providers(&self) -> std::sync::MutexGuard<'_, ProviderManager> {
        self.providers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

impl RuntimeHost for AppHost {
    fn push_snapshot(&self, snapshot: BarSnapshot) {
        self.waker.push_snapshot(snapshot);
    }
    fn send_wm(&self, cmd: WmCommand) {
        self.wm.send(cmd);
    }
    fn set_providers(&self, active: HashSet<ProviderKind>) {
        self.providers().set_active(active);
    }
    fn set_stats_intervals(&self, intervals: StatsIntervals) {
        self.providers().set_intervals(intervals);
    }
    fn submit_exec(&self, req: ExecRequest) {
        self.exec.submit(req);
    }
    fn cancel_all_exec(&self) {
        self.exec.cancel_all();
    }
    fn format_time(&self, unix: i64, pattern: &str) -> String {
        ProviderManager::format_time(unix, pattern)
    }
    fn audio_toggle_mute(&self) {
        self.providers().audio_toggle_mute();
    }
    fn audio_step(&self, delta: i32) {
        self.providers().audio_step(delta);
    }
    fn audio_set_percent(&self, percent: u32) {
        self.providers().audio_set_percent(percent);
    }
    fn log_warn(&self, msg: &str) {
        eprintln!("[meguribar] warn: {msg}");
    }
    fn log_error(&self, msg: &str) {
        eprintln!("[meguribar] error: {msg}");
    }
}

// ---------------------------------------------------------------------------
// Signals
// ---------------------------------------------------------------------------

struct SignalSources(Vec<DispatchRetained<DispatchSource>>);

impl Drop for SignalSources {
    fn drop(&mut self) {
        for s in &self.0 {
            s.cancel();
        }
        // A second signal during teardown ends the process at once.
        for sig in SIGNALS {
            set_signal_handler(sig, libc::SIG_DFL);
        }
    }
}

const SIGNALS: [libc::c_int; 2] = [libc::SIGINT, libc::SIGTERM];

/// Does nothing: the dispatch source below does the work.
extern "C" fn ignore_signal(_: libc::c_int) {}

fn set_signal_handler(sig: libc::c_int, handler: libc::sighandler_t) {
    // SAFETY: a zeroed `sigaction` is valid; the mask is then emptied
    // explicitly and the handler is either a disposition constant or an
    // async-signal-safe function that does nothing.
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = handler;
        libc::sigemptyset(&raw mut action.sa_mask);
        action.sa_flags = libc::SA_RESTART;
        libc::sigaction(sig, &raw const action, std::ptr::null_mut());
    }
}

fn install_signal_handlers(waker: &Arc<MainWaker>) -> SignalSources {
    let mut sources = Vec::new();
    for sig in SIGNALS {
        // A signal source sees the signal only once the default action is
        // off. A caught signal (not `SIG_IGN`) also resets to the default
        // in `bar.exec` children on exec, so they stay killable by Ctrl-C.
        set_signal_handler(
            sig,
            ignore_signal as extern "C" fn(libc::c_int) as libc::sighandler_t,
        );
        // SAFETY: the signal type takes the signal number as its handle and
        // no mask; the main queue lives for the whole process.
        let source = unsafe {
            DispatchSource::new(
                &raw const dispatch2::_dispatch_source_type_signal as *mut _,
                sig as usize,
                0,
                Some(DispatchQueue::main()),
            )
        };
        let waker = Arc::clone(waker);
        let block = RcBlock::new(move || waker.request_shutdown());
        // SAFETY: the source copies the block; it runs on the main queue.
        unsafe { source.set_event_handler_with_block(RcBlock::as_ptr(&block)) };
        source.resume();
        sources.push(source);
    }
    SignalSources(sources)
}

fn stop_app(mtm: MainThreadMarker) {
    let app = NSApplication::sharedApplication(mtm);
    app.stop(None);
    // `stop:` takes effect after the next event: post one so `run` returns now.
    if let Some(ev) = NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
        NSEventType::ApplicationDefined,
        NSPoint::new(0.0, 0.0),
        NSEventModifierFlags::empty(),
        0.0,
        0,
        None,
        0,
        0,
        0,
    ) {
        app.postEvent_atStart(&ev, true);
    }
}

// ---------------------------------------------------------------------------
// Main-thread state
// ---------------------------------------------------------------------------

thread_local! {
    static APP: RefCell<Option<Rc<RefCell<AppState>>>> = const { RefCell::new(None) };
}

/// Main-thread events from AppKit callbacks. They may arrive while the state
/// is already borrowed (a notification posted from inside a frame or show
/// call runs synchronously), so each goes through [`handle`].
#[derive(Debug, Clone)]
enum MainEvent {
    ScreensChanged,
    Accessibility(bool),
    LowPower(bool),
    Visibility(String, bool),
    Backing(String, f64),
    /// The hovered node changed: repaint at once, without waiting for Lua.
    Hover(String),
    Pointer(f64, f64),
}

fn handle(ev: MainEvent) {
    let Some(state) = APP.with(|a| a.borrow().clone()) else {
        return;
    };
    match state.try_borrow_mut() {
        Ok(mut s) => s.handle(ev),
        // Re-entered: run it right after the current work.
        Err(_) => DispatchQueue::main().exec_async(move || handle(ev)),
    }
}

fn flush_main() {
    let Some(state) = APP.with(|a| a.borrow().clone()) else {
        return;
    };
    let Ok(mut s) = state.try_borrow_mut() else {
        DispatchQueue::main().exec_async(flush_main);
        return;
    };
    let p = s.waker.take();
    if p.shutdown_requested {
        stop_app(s.mtm);
        return;
    }
    let mut repaint = p.icons_dirty;
    if let Some(on) = p.low_power_mode
        && on != s.low_power_mode
    {
        s.low_power_mode = on;
        repaint = true;
    }
    if let Some(snapshot) = p.latest_snapshot {
        s.apply_snapshot(snapshot);
    } else if repaint {
        s.repaint_all();
    }
}

struct MonitorSurface {
    window: BarWindow,
    renderer: PanelRenderer,
    last_layout: Option<ComputedLayout>,
    /// A snapshot arrived while the panel was occluded and was not laid out;
    /// lay out again once it is visible (§3.1).
    layout_dirty: bool,
    /// `primary_height` the window frame was last set with.
    primary_height: f64,
}

struct AppState {
    mtm: MainThreadMarker,
    waker: Arc<MainWaker>,
    icons: Arc<IconCache>,
    measurer: CoreTextMeasurer,
    lua_tx: Sender<LuaMsg>,
    wm: Arc<WmClient>,
    monitors: Vec<MonitorInfo>,
    primary_height: f64,
    /// Read by the pointer monitor on every event.
    primary_height_cell: Rc<Cell<f64>>,
    windows: HashMap<String, MonitorSurface>,
    last_snapshot: Option<BarSnapshot>,
    last_reserves: Option<ReserveState>,
    reduce_transparency: bool,
    low_power_mode: bool,
    pointer_monitor: Option<PointerMonitor>,
}

impl AppState {
    fn handle(&mut self, ev: MainEvent) {
        match ev {
            MainEvent::ScreensChanged => self.screens_changed(),
            MainEvent::Accessibility(reduce) => {
                if reduce != self.reduce_transparency {
                    self.reduce_transparency = reduce;
                    self.repaint_all();
                }
            }
            MainEvent::LowPower(on) => {
                if on != self.low_power_mode {
                    self.low_power_mode = on;
                    self.repaint_all();
                }
            }
            MainEvent::Visibility(uuid, visible) => {
                if !visible {
                    return;
                }
                let dirty = self.windows.get(&uuid).is_some_and(|s| s.layout_dirty);
                match self.last_snapshot.take() {
                    Some(snapshot) if dirty => {
                        self.layout_monitor(&uuid, &snapshot);
                        self.last_snapshot = Some(snapshot);
                    }
                    other => {
                        self.last_snapshot = other;
                        self.repaint(&uuid);
                    }
                }
            }
            MainEvent::Backing(uuid, scale) => {
                if let Some(s) = self.windows.get_mut(&uuid) {
                    s.renderer.set_backing_scale(scale);
                }
                if let Some(m) = self.monitors.iter_mut().find(|m| m.uuid == uuid) {
                    m.scale = scale;
                }
                if let Some(snapshot) = self.last_snapshot.take() {
                    self.layout_monitor(&uuid, &snapshot);
                    self.last_snapshot = Some(snapshot);
                }
            }
            MainEvent::Hover(uuid) => self.repaint(&uuid),
            MainEvent::Pointer(x, y) => {
                for m in &self.monitors {
                    if let Some(s) = self.windows.get(&m.uuid) {
                        s.window.update_menubar_fade(Some((x, y)), m.bounds);
                    }
                }
            }
        }
    }

    fn screens_changed(&mut self) {
        let (monitors, primary_height) = enumerate_monitors(self.mtm);
        self.monitors = monitors;
        self.primary_height = primary_height;
        self.primary_height_cell.set(primary_height);
        self.drop_missing_windows();
        let _ = self.lua_tx.send(LuaMsg::SetMonitors(self.monitors.clone()));
        // The config is unchanged: only re-place and re-lay out the panels.
        if let Some(snapshot) = self.last_snapshot.take() {
            self.layout_all(&snapshot);
            self.last_snapshot = Some(snapshot);
        }
    }

    /// A panel whose display is gone goes at once: AppKit would otherwise
    /// move it onto another screen (§3.2).
    fn drop_missing_windows(&mut self) {
        let live: HashSet<&str> = self.monitors.iter().map(|m| m.uuid.as_str()).collect();
        let gone: Vec<String> = self
            .windows
            .keys()
            .filter(|k| !live.contains(k.as_str()))
            .cloned()
            .collect();
        for uuid in gone {
            if let Some(mut s) = self.windows.remove(&uuid) {
                s.window.panel().orderOut(None);
                s.renderer.detach();
            }
        }
    }

    fn apply_snapshot(&mut self, snapshot: BarSnapshot) {
        let config_changed = self
            .last_snapshot
            .as_ref()
            .is_none_or(|old| old.config != snapshot.config);
        if config_changed {
            for s in self.windows.values() {
                s.window.apply_config(&snapshot.config);
            }
            self.update_pointer_monitor(&snapshot.config);
        }
        self.layout_all(&snapshot);
        self.last_snapshot = Some(snapshot);
    }

    fn layout_all(&mut self, snapshot: &BarSnapshot) {
        let uuids: Vec<String> = self.monitors.iter().map(|m| m.uuid.clone()).collect();
        for uuid in &uuids {
            self.layout_monitor(uuid, snapshot);
        }
        self.update_reserves(snapshot);
    }

    /// Lays out one monitor's tree, moves or creates its panel, and paints
    /// it when it is visible. An occluded panel is only marked dirty.
    fn layout_monitor(&mut self, uuid: &str, snapshot: &BarSnapshot) {
        let Some(monitor) = self.monitors.iter().find(|m| m.uuid == uuid) else {
            return;
        };
        let config = &snapshot.config;
        let Some(tree) = snapshot.monitors.iter().find(|t| t.monitor_uuid == uuid) else {
            // Lua drew nothing here: keep the panel out of the way of clicks.
            if let Some(s) = self.windows.get_mut(uuid) {
                s.window.hide();
                s.last_layout = None;
                s.layout_dirty = false;
            }
            return;
        };
        if let Some(s) = self.windows.get_mut(uuid)
            && defer_layout(
                s.window.panel().is_self_hidden(),
                s.window.is_drawing_visible(),
            )
        {
            s.layout_dirty = true;
            return;
        }
        let root = match &snapshot.error_banner {
            Some(msg) => with_error_banner(tree.root.clone(), msg, &config.font),
            None => tree.root.clone(),
        };
        let layout = layout::compute_layout(&root, monitor, config, &mut self.measurer);

        let surface = match self.windows.entry(uuid.to_owned()) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(e) => {
                let handlers = handlers_for(&self.lua_tx);
                let window = BarWindow::new(
                    self.mtm,
                    uuid,
                    layout.panel_frame,
                    self.primary_height,
                    config,
                    handlers,
                );
                let renderer = PanelRenderer::attach(
                    self.mtm,
                    &window.root_view(),
                    layout.local_size,
                    monitor.scale,
                    Arc::clone(&self.icons),
                );
                e.insert(MonitorSurface {
                    window,
                    renderer,
                    last_layout: None,
                    layout_dirty: false,
                    // Forces the first `set_frame`, which adds the Fitts band.
                    primary_height: f64::NAN,
                })
            }
        };
        surface.layout_dirty = false;
        let fitts = layout.hit_map.fitts();
        if surface.window.frame() != layout.panel_frame
            || surface.window.fitts() != fitts
            || surface.primary_height != self.primary_height
        {
            surface
                .window
                .set_frame(layout.panel_frame, fitts, self.primary_height);
            surface.primary_height = self.primary_height;
        }
        surface.window.set_hit_map(layout.hit_map.clone());
        surface.last_layout = Some(layout);
        let showing = surface.window.panel().is_self_hidden();
        if showing {
            // Drawable first, so the paint below lands before the panel is
            // on screen: a re-shown panel never flashes its old layers.
            surface.window.panel().prepare_show();
        }
        paint(
            surface,
            self.reduce_transparency,
            self.low_power_mode,
            config.glass_spacing,
        );
        if showing {
            surface.window.panel().order_front();
        }
    }

    fn glass_spacing(&self) -> f64 {
        self.last_snapshot
            .as_ref()
            .map_or(BarConfig::default().glass_spacing, |s| {
                s.config.glass_spacing
            })
    }

    fn repaint(&mut self, uuid: &str) {
        let spacing = self.glass_spacing();
        if let Some(s) = self.windows.get_mut(uuid) {
            paint(s, self.reduce_transparency, self.low_power_mode, spacing);
        }
    }

    fn repaint_all(&mut self) {
        let spacing = self.glass_spacing();
        for s in self.windows.values_mut() {
            paint(s, self.reduce_transparency, self.low_power_mode, spacing);
        }
    }

    fn update_pointer_monitor(&mut self, config: &BarConfig) {
        match (fade_applies(config), self.pointer_monitor.is_some()) {
            (true, false) => {
                let ph = Rc::clone(&self.primary_height_cell);
                self.pointer_monitor = Some(PointerMonitor::new(
                    self.mtm,
                    move || ph.get(),
                    |x, y| handle(MainEvent::Pointer(x, y)),
                ));
            }
            (false, true) => self.pointer_monitor = None,
            _ => {}
        }
    }

    fn update_reserves(&mut self, snapshot: &BarSnapshot) {
        let config = &snapshot.config;
        let monitors = monitors_with_bars(&self.monitors, snapshot);
        let entries = layout::build_reserve_entries(&monitors, config);
        if let Some((cmd, next)) = reserve_update(self.last_reserves.as_ref(), config, entries) {
            self.wm.send(cmd);
            self.last_reserves = Some(next);
        }
    }
}

fn handlers_for(lua_tx: &Sender<LuaMsg>) -> BarWindowHandlers {
    let lua_tx = lua_tx.clone();
    BarWindowHandlers {
        // Input goes straight to Lua; nothing on the main thread waits for it.
        on_input: Rc::new(move |ev| {
            let _ = lua_tx.send(LuaMsg::Input(ev));
        }),
        on_hover_visual_change: Rc::new(|uuid, _| {
            handle(MainEvent::Hover(uuid.to_owned()));
        }),
        on_visibility_changed: Rc::new(|uuid, visible| {
            handle(MainEvent::Visibility(uuid.to_owned(), visible));
        }),
        on_backing_changed: Rc::new(|uuid, scale| {
            handle(MainEvent::Backing(uuid.to_owned(), scale));
        }),
    }
}

/// Draws the surface's last layout unless the panel is hidden or occluded;
/// it is drawn again when it becomes visible.
fn paint(s: &mut MonitorSurface, reduce_transparency: bool, low_power: bool, glass_spacing: f64) {
    if !s.window.is_drawing_visible() {
        return;
    }
    let Some(layout) = &s.last_layout else {
        return;
    };
    let hovered = s.window.hovered_node();
    s.renderer.apply(
        layout,
        hovered.as_ref().map(|(id, key)| (*id, key.as_str())),
        s.window.backing_scale(),
        reduce_transparency,
        low_power,
        glass_spacing,
    );
}

// ---------------------------------------------------------------------------
// Pure helpers
// ---------------------------------------------------------------------------

/// Whether a snapshot for an existing panel waits for it to become visible:
/// only a shown panel that is occluded. A self-hidden panel is laid out, since
/// that is what shows it again.
pub fn defer_layout(self_hidden: bool, drawing_visible: bool) -> bool {
    !self_hidden && !drawing_visible
}

/// The monitors Lua drew a bar on: only these reserve screen space, since a
/// monitor without a tree has its panel hidden.
pub fn monitors_with_bars(monitors: &[MonitorInfo], snapshot: &BarSnapshot) -> Vec<MonitorInfo> {
    monitors
        .iter()
        .filter(|m| snapshot.monitors.iter().any(|t| t.monitor_uuid == m.uuid))
        .cloned()
        .collect()
}

/// `(enabled, linger_ms, entries)` as last sent to MeguriWM.
pub type ReserveState = (bool, u32, Vec<ReserveEntryDto>);

/// The reservation command to send, if any, and the state it leaves: only
/// changes are sent (§3.2), and turning `reserve` off clears once.
pub fn reserve_update(
    last: Option<&ReserveState>,
    config: &BarConfig,
    entries: Vec<ReserveEntryDto>,
) -> Option<(WmCommand, ReserveState)> {
    if config.reserve {
        let next = (true, config.linger_ms, entries);
        if last == Some(&next) {
            return None;
        }
        let cmd = WmCommand::SetReserves {
            key: RESERVE_KEY.into(),
            linger_ms: next.1,
            entries: next.2.clone(),
        };
        Some((cmd, next))
    } else {
        match last {
            Some((true, ..)) => Some((
                WmCommand::ClearReserves {
                    key: Some(RESERVE_KEY.into()),
                },
                (false, config.linger_ms, Vec::new()),
            )),
            _ => None,
        }
    }
}

/// The text the banner shows: the first line of `msg`, shortened.
pub fn banner_text(msg: &str) -> String {
    let line = msg.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    let line = line.trim();
    let mut out: String = line.chars().take(ERROR_BANNER_MAX_CHARS).collect();
    if line.chars().count() > ERROR_BANNER_MAX_CHARS {
        out.push('…');
    }
    format!("⚠ {out}")
}

fn banner_node(msg: &str, font: &FontSpec) -> UiNode {
    let mut n = UiNode::text(
        ERROR_BANNER_WIDGET,
        0,
        ERROR_BANNER_KEY,
        banner_text(msg),
        font.clone(),
        true,
    );
    n.layout.padding = Edges::xy(8.0, 2.0);
    n.layout.flex_shrink = 1.0;
    n.style.bg = Some(Color::rgba(0.78, 0.16, 0.16, 0.92));
    n.style.text_color = Some(Color::WHITE);
    n.style.radius = Some(6.0);
    n
}

/// Shows a config error on the bar itself (§6.1): appended to the right
/// slot, or after a custom root.
pub fn with_error_banner(root: MonitorRoot, msg: &str, font: &FontSpec) -> MonitorRoot {
    let banner = banner_node(msg, font);
    let wrap = |children: Vec<UiNode>| {
        let mut c = UiNode::container(ERROR_BANNER_WIDGET, 0, "__meguribar_error_row", children);
        c.layout.gap = 6.0;
        c
    };
    match root {
        MonitorRoot::Slots {
            left,
            center,
            right,
        } => {
            let children = match right {
                Some(r) => vec![*r, banner],
                None => vec![banner],
            };
            MonitorRoot::Slots {
                left,
                center,
                right: Some(Box::new(wrap(children))),
            }
        }
        MonitorRoot::Custom(node) => {
            let mut inner = *node;
            if !matches!(inner.kind, NodeKind::Notch) {
                inner.layout.flex_grow = inner.layout.flex_grow.max(1.0);
                inner.layout.flex_shrink = inner.layout.flex_shrink.max(1.0);
            }
            let mut row = wrap(vec![inner, banner]);
            row.layout.align_items = Some(crate::model::AlignItems::Center);
            MonitorRoot::Custom(Box::new(row))
        }
    }
}

#[cfg(test)]
mod tests {
    use meguri_ipc::{InsetsDto, ReserveAnchor};

    use super::*;

    fn entry(top: f64) -> ReserveEntryDto {
        ReserveEntryDto {
            monitor: "M".into(),
            anchor: ReserveAnchor::Visible,
            insets: InsetsDto {
                top,
                right: 0.0,
                bottom: 0.0,
                left: 0.0,
            },
        }
    }

    #[test]
    fn reserves_are_sent_once_until_they_change() {
        let config = BarConfig::default();
        let (cmd, state) = reserve_update(None, &config, vec![entry(36.0)]).unwrap();
        assert_eq!(
            cmd,
            WmCommand::SetReserves {
                key: "meguribar".into(),
                linger_ms: config.linger_ms,
                entries: vec![entry(36.0)],
            }
        );
        assert!(reserve_update(Some(&state), &config, vec![entry(36.0)]).is_none());
        let (cmd, _) = reserve_update(Some(&state), &config, vec![entry(40.0)]).unwrap();
        assert!(matches!(cmd, WmCommand::SetReserves { .. }));

        let lingering = BarConfig {
            linger_ms: 100,
            ..config
        };
        assert!(reserve_update(Some(&state), &lingering, vec![entry(36.0)]).is_some());
    }

    #[test]
    fn turning_reserve_off_clears_once() {
        let on = BarConfig::default();
        let off = BarConfig {
            reserve: false,
            ..BarConfig::default()
        };
        assert!(reserve_update(None, &off, vec![]).is_none());
        let (_, state) = reserve_update(None, &on, vec![entry(36.0)]).unwrap();
        let (cmd, cleared) = reserve_update(Some(&state), &off, vec![]).unwrap();
        assert_eq!(
            cmd,
            WmCommand::ClearReserves {
                key: Some("meguribar".into())
            }
        );
        assert!(reserve_update(Some(&cleared), &off, vec![]).is_none());
        // Back on: set again.
        assert!(reserve_update(Some(&cleared), &on, vec![entry(36.0)]).is_some());
    }

    fn text_of(n: &UiNode) -> Option<&str> {
        match &n.kind {
            NodeKind::Text { content, .. } => Some(content),
            _ => None,
        }
    }

    fn children(n: &UiNode) -> &[UiNode] {
        match &n.kind {
            NodeKind::Container { children } => children,
            _ => &[],
        }
    }

    #[test]
    fn banner_goes_after_the_right_slot() {
        let font = FontSpec::default();
        let right = UiNode::text(3, 1, "r", "right", font.clone(), false);
        let root = MonitorRoot::Slots {
            left: None,
            center: None,
            right: Some(Box::new(right.clone())),
        };
        let MonitorRoot::Slots {
            right: Some(r),
            left,
            center,
        } = with_error_banner(root, "boom\nstack", &font)
        else {
            panic!("slots expected");
        };
        assert!(left.is_none() && center.is_none());
        let kids = children(&r);
        assert_eq!(kids.len(), 2);
        assert_eq!(kids[0], right);
        assert_eq!(kids[1].key, ERROR_BANNER_KEY);
        assert_eq!(text_of(&kids[1]), Some("⚠ boom"));
        assert!(!kids[1].interactive.any());
    }

    #[test]
    fn banner_fills_an_empty_right_slot() {
        let font = FontSpec::default();
        let root = MonitorRoot::Slots {
            left: None,
            center: None,
            right: None,
        };
        let MonitorRoot::Slots { right: Some(r), .. } = with_error_banner(root, "e", &font) else {
            panic!("slots expected");
        };
        assert_eq!(children(&r).len(), 1);
    }

    #[test]
    fn banner_follows_a_custom_root() {
        let font = FontSpec::default();
        let inner = UiNode::container(9, 1, "root", vec![]);
        let MonitorRoot::Custom(row) =
            with_error_banner(MonitorRoot::Custom(Box::new(inner)), "e", &font)
        else {
            panic!("custom expected");
        };
        let kids = children(&row);
        assert_eq!(kids[0].key, "root");
        assert_eq!(kids[0].layout.flex_grow, 1.0);
        assert_eq!(kids[1].key, ERROR_BANNER_KEY);
    }

    #[test]
    fn banner_text_is_one_short_line() {
        assert_eq!(banner_text("\n  first  \nsecond"), "⚠ first");
        let long = "x".repeat(500);
        let t = banner_text(&long);
        assert_eq!(t.chars().count(), 2 + ERROR_BANNER_MAX_CHARS + 1);
        assert!(t.ends_with('…'));
    }

    fn monitor(uuid: &str) -> MonitorInfo {
        MonitorInfo {
            uuid: uuid.into(),
            display_id: 1,
            name: uuid.into(),
            bounds: crate::model::Rect::new(0.0, 0.0, 1920.0, 1080.0),
            visible: crate::model::Rect::new(0.0, 24.0, 1920.0, 1056.0),
            scale: 2.0,
            primary: true,
            safe_top: 0.0,
            aux_top_left_width: 0.0,
            aux_top_right_width: 0.0,
            notch: None,
        }
    }

    #[test]
    fn only_monitors_with_a_bar_reserve_space() {
        let monitors = vec![monitor("A"), monitor("B"), monitor("C")];
        let snapshot = BarSnapshot {
            config: BarConfig::default(),
            monitors: vec![crate::model::MonitorTree {
                monitor_uuid: "B".into(),
                root: MonitorRoot::Slots {
                    left: None,
                    center: None,
                    right: None,
                },
            }],
            error_banner: None,
        };
        let with_bars = monitors_with_bars(&monitors, &snapshot);
        assert_eq!(with_bars.len(), 1);
        assert_eq!(with_bars[0].uuid, "B");
        let entries = layout::build_reserve_entries(&with_bars, &snapshot.config);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].monitor, "B");
    }

    #[test]
    fn occluded_panels_defer_layout_until_visible() {
        // Shown and occluded: mark dirty, skip layout and paint.
        assert!(defer_layout(false, false));
        // Visible: lay out now.
        assert!(!defer_layout(false, true));
        // Hidden by us: laying out is what shows it again.
        assert!(!defer_layout(true, false));
    }

    #[test]
    fn forward_buffers_until_connected() {
        let f = LuaForward::default();
        f.send(LuaMsg::Reload);
        f.send(LuaMsg::Shutdown);
        let (tx, rx) = std::sync::mpsc::channel();
        f.connect(tx);
        f.send(LuaMsg::Reload);
        let got: Vec<LuaMsg> = rx.try_iter().collect();
        assert_eq!(got, vec![LuaMsg::Reload, LuaMsg::Shutdown, LuaMsg::Reload]);
        f.disconnect();
        f.send(LuaMsg::Reload);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn waker_merges_updates_until_taken() {
        let w = MainWaker::default();
        // Mark one block in flight so the test queues none on the main queue.
        w.scheduled.store(true, Ordering::Release);
        w.icons_ready();
        w.low_power_mode(true);
        w.low_power_mode(false);
        let p = w.take();
        assert!(p.icons_dirty);
        assert_eq!(p.low_power_mode, Some(false));
        assert!(p.latest_snapshot.is_none() && !p.shutdown_requested);
        assert!(!w.scheduled.load(Ordering::Acquire));
        let p = w.take();
        assert!(!p.icons_dirty && p.low_power_mode.is_none());
    }
}
