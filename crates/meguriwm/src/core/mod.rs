//! The core thread: owns the [`World`] and applies observations in batches. It never
//! calls AX, so no app can stall it.

mod inbox;
mod ipc;
mod observe;
mod tiler;

pub use inbox::{Action, BatchStats, Call, Drag, Inbox, Outcome, Output};
pub use ipc::{IpcFeed, IpcSink};
pub use tiler::{CoreEvent, Handles, PlainHandle, Tiler};

use crate::{
    border::{self, Borders},
    clock::{Clock, Screen},
    config,
    cover::{self, Covers},
    observe::{
        app::AppHandle,
        runloop::{Mailbox, Timer, Waker},
    },
    query::Snapshot,
};
use inbox::{Input, Move, Source, Stamped};
use ipc::{Dispatched, Waits};
use meguri_core::{Change, Command, Pid, Style, WindowId, World};
use meguri_sys::{
    input::Click,
    overlay,
    skylight::ConnectionId,
    thread::{Qos, set_current_qos},
};
use objc2_core_foundation::{CFRunLoop, CFRunLoopTimer};
use observe::{Backoff, MinimizeProbe, Settling, Subscription};
use std::{
    collections::HashMap,
    ffi::c_void,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant},
};
use tiler::{Focuser, Scene};

struct Core {
    cid: ConnectionId,
    world: World,
    apps: HashMap<Pid, AppHandle>,
    next_generation: u64,
    inbox: Option<Arc<Inbox>>,
    /// Kept to swap with the inbox's queue.
    inputs: Vec<Stamped>,
    retry: Option<Timer>,
    listing: Backoff,
    query: Backoff,
    subscription: Subscription,
    spaces_warned: bool,
    tiler: Option<Tiler>,
    borders: Option<Borders>,
    covers: Option<Covers>,
    clock: Option<Clock>,
    settling: Settling,
    minimize_probe: MinimizeProbe,
    output: Box<dyn Output>,
    /// The commands of the waited IPC dispatches.
    waits: Waits,
}

/// The inputs of one batch, sorted by what handles them.
#[derive(Default)]
struct Batch {
    stale: usize,
    changes: Vec<Change>,
    commands: Vec<(Command, Option<WindowId>)>,
    drags: Vec<Drag>,
    moves: Vec<Move>,
    actions: Vec<Action>,
    restack: Vec<WindowId>,
    quit: Option<i32>,
    queries: Vec<mpsc::Sender<Arc<Snapshot>>>,
    ipc_states: Vec<u64>,
    dispatched: Vec<Dispatched>,
    clock: ClockUpdate,
}

#[derive(Default)]
enum ClockUpdate {
    #[default]
    Unchanged,
    Screen(Option<Screen>),
}

/// When a batch was taken, and of what.
#[derive(Clone, Copy)]
struct Taken {
    at: Instant,
    inputs: usize,
    queue_delay: Duration,
}

/// What a core that tiles starts with besides its tiler: the screen to take frames
/// from if the placer animates, and the border style, if any.
struct Startup {
    screen: Option<Screen>,
    border: Option<Style>,
}

/// A core that only observes: nothing is laid out, placed or focused.
pub fn observe_only(cid: ConnectionId, output: Box<dyn Output>) -> std::io::Result<Arc<Inbox>> {
    spawn(cid, None, output)
}

/// A core that tiles with `tiler`, configured with `settings` first. `screen` is
/// needed if the placer animates.
pub fn tile(
    cid: ConnectionId,
    mut tiler: Tiler,
    screen: Option<Screen>,
    settings: config::Settings,
    output: Box<dyn Output>,
) -> std::io::Result<Arc<Inbox>> {
    let border = tiler.configure(settings);
    spawn(cid, Some((tiler, Startup { screen, border })), output)
}

fn spawn(
    cid: ConnectionId,
    tiling: Option<(Tiler, Startup)>,
    output: Box<dyn Output>,
) -> std::io::Result<Arc<Inbox>> {
    let (ready_tx, ready_rx) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("meguri-core".into())
        .spawn(move || run(cid, tiling, output, ready_tx))?;
    ready_rx
        .recv()
        .map_err(|_| std::io::Error::other("core thread exited during setup"))
}

fn run(
    cid: ConnectionId,
    tiling: Option<(Tiler, Startup)>,
    output: Box<dyn Output>,
    ready: mpsc::SyncSender<Arc<Inbox>>,
) {
    // PoC 4: utility QoS misses frames under load; default or higher does not.
    set_current_qos(Qos::UserInteractive);
    let (tiler, startup) = tiling.unzip();
    let core = Box::into_raw(Box::new(Core {
        cid,
        world: World::new(),
        apps: HashMap::new(),
        next_generation: 0,
        inbox: None,
        inputs: Vec::new(),
        retry: None,
        listing: Backoff::default(),
        query: Backoff::default(),
        subscription: Subscription::default(),
        spaces_warned: false,
        tiler,
        settling: Settling::default(),
        minimize_probe: MinimizeProbe::default(),
        borders: None,
        covers: None,
        clock: None,
        output,
        waits: Waits::default(),
    }));
    // SAFETY: the core lives for the rest of the process; it is never freed.
    let Some(waker) = (unsafe { Waker::install(core.cast(), perform) }) else {
        return;
    };
    // SAFETY: as above.
    let retry = unsafe { Timer::install(core.cast(), fire) };
    if retry.is_none() {
        eprintln!(
            "meguriwm: could not create the retry timer; failed calls wait for the next event"
        );
    }
    let inbox = Arc::new(Inbox(Mailbox::new(waker)));
    // SAFETY: no callback can run before the run loop does.
    unsafe {
        (*core).inbox = Some(inbox.clone());
        (*core).retry = retry;
        if let Some(startup) = startup {
            start_tiler(core, &inbox, startup);
        }
    }
    if ready.send(inbox).is_ok() {
        CFRunLoop::run();
    }
}

/// Starts the threads and the display link the tiler works with.
///
/// # Safety
///
/// `core` is the leaked core, and no run loop callback can run yet.
unsafe fn start_tiler(core: *mut Core, inbox: &Arc<Inbox>, startup: Startup) {
    // SAFETY: as the caller promises.
    let this = unsafe { &mut *core };
    let Some(tiler) = &mut this.tiler else {
        return;
    };
    if let Err(e) = tiler.placer.start(inbox.clone()) {
        eprintln!("meguriwm: could not start the Dock bridge thread: {e}");
    }
    match Focuser::spawn(inbox.clone()) {
        Ok(focuser) => tiler.focuser = Some(focuser),
        Err(e) => eprintln!(
            "meguriwm: could not start the focus thread ({e}); windows are focused on the core thread"
        ),
    }
    if tiler.placer.animates() {
        match startup.screen {
            Some(screen) => replace_clock(&mut this.clock, core, Some(screen)),
            None => {
                eprintln!(
                    "meguriwm: no screen to take frames from; windows are placed without animations"
                );
                tiler.placer.stop_animating();
            }
        }
    }
    // The placer makes stand-ins for drags whenever it shows them by transforms,
    // with or without motions.
    if tiler.placer.animates() {
        if overlay::capture_allowed() {
            match Covers::spawn(inbox.clone()) {
                Ok(covers) => {
                    tiler.placer.enable_covers();
                    this.covers = Some(covers);
                }
                Err(e) => eprintln!("meguriwm: no stand-ins: {e}"),
            }
        } else {
            eprintln!(
                "meguriwm: no Screen Recording access; a window resized with the mouse may show at the wrong size for a frame when let go"
            );
        }
    }
    if let Some(style) = startup.border {
        match Borders::spawn(style, inbox.clone()) {
            Ok(mut borders) => {
                if this.clock.is_none() {
                    borders.stop_fading();
                }
                this.borders = Some(borders);
            }
            Err(e) => {
                eprintln!("meguriwm: no borders: {e}");
                tiler.no_borders();
            }
        }
    }
}

impl Core {
    fn drain(&mut self) {
        let Some(inbox) = self.inbox.clone() else {
            return;
        };
        let mut inputs = std::mem::take(&mut self.inputs);
        inbox.0.take_into(&mut inputs);
        let pending = self.has_pending_work();
        if inputs.is_empty() && !pending {
            self.inputs = inputs;
            // A timer that fired a little early still leaves its work owed.
            self.arm_retry(Instant::now());
            return;
        }
        let at = Instant::now();
        let taken = Taken {
            at,
            inputs: inputs.len(),
            queue_delay: inputs
                .iter()
                .map(|s| s.at)
                .min()
                .map_or(Duration::ZERO, |stamp| at.saturating_duration_since(stamp)),
        };
        // The pointer moving alone only decides what to focus; a swipe of a tape only
        // moves its camera, which the placer shows by frames, until it ends (and
        // the layout it then asks for is due at once).
        if !pending
            && inputs
                .iter()
                .all(|s| matches!(s.input, Input::Pointer { .. } | Input::Scroll(_)))
        {
            let mut moves: Vec<Move> = Vec::new();
            let mut actions = Vec::new();
            for s in inputs.drain(..) {
                match s.input {
                    Input::Pointer { at, under } => moves.push((s.at, at, under)),
                    Input::Scroll(event) => self.scroll(event, &mut actions),
                    _ => {}
                }
            }
            self.inputs = inputs;
            self.follow_pointer(&moves, actions, taken);
            return;
        }
        let mut batch = Batch::default();
        for stamped in inputs.drain(..) {
            self.take(stamped, &inbox, at, &mut batch);
        }
        self.inputs = inputs;
        self.process(batch, taken);
    }

    fn follow_pointer(&mut self, moves: &[Move], mut actions: Vec<Action>, taken: Taken) {
        let live = self.live();
        if let Some(tiler) = &mut self.tiler {
            if live {
                tiler.follow_mouse(&self.world, moves, &mut actions);
                tiler.observe_pointer(&self.world);
            }
            tiler.raise_in_apps(&self.apps);
        }
        self.sync_clock();
        if !actions.is_empty() {
            let stats = BatchStats {
                inputs: taken.inputs,
                stale: 0,
                queue_delay: taken.queue_delay,
                listing: None,
                query: None,
                layout: None,
                processing: taken.at.elapsed(),
            };
            self.output.batch(&self.world, &[], &actions, &stats);
        }
        self.arm_retry(Instant::now());
    }

    fn take(&mut self, stamped: Stamped, inbox: &Arc<Inbox>, now: Instant, batch: &mut Batch) {
        let Stamped { at, source, input } = stamped;
        if !self.is_current(source) {
            batch.stale += 1;
            return;
        }
        match input {
            Input::Event(event) => self.take_event(event, inbox, now, batch),
            Input::Command { command, subject } => {
                self.waits.sent(None);
                batch.commands.push((command, subject));
            }
            Input::IpcDispatch {
                token,
                command,
                subject,
                wait,
            } => {
                self.waits.sent(wait.then_some(token));
                batch.commands.push((command, subject));
            }
            Input::IpcState(token) => batch.ipc_states.push(token),
            Input::SetReserved(reserved) => {
                if let Some(tiler) = &mut self.tiler
                    && tiler.tiling.set_reserved(&self.world, reserved)
                {
                    tiler.lay_out_again();
                }
            }
            Input::DisplaysChanging => self.displays_changing(now, &mut batch.actions),
            Input::RefreshClock(screen) => batch.clock = ClockUpdate::Screen(screen),
            Input::Drag(drag) => batch.drags.push(drag),
            Input::Pointer { at: to, under } => batch.moves.push((at, to, under)),
            Input::Configure(settings) => self.configure(*settings),
            Input::Query(reply) => batch.queries.push(reply),
            Input::Quit { code } => {
                batch.quit.get_or_insert(code);
            }
            Input::FocusFailed { id, reason } => {
                if let Some(tiler) = &mut self.tiler {
                    tiler.focus_failed(id);
                }
                batch.actions.push(Action::FocusFailed { id, reason });
            }
            Input::Border(border::Reply::Settled { id }) => {
                if let Some(tiler) = &mut self.tiler {
                    tiler.placer.companion_settled(id);
                }
            }
            Input::Border(reply) => {
                if let Some(borders) = &mut self.borders {
                    borders.answer(reply);
                }
            }
            Input::Resized { id, frame } => {
                if let Some(tiler) = &mut self.tiler {
                    let placed = tiler.placer.resized(id, frame, Instant::now());
                    tiler.take_placed(&self.world, placed, &mut batch.actions);
                }
            }
            Input::MinWidth { id, width } => {
                if let Some(tiler) = &mut self.tiler {
                    tiler.on_min_width(&self.world, id, width);
                }
            }
            Input::Scroll(event) => self.scroll(event, &mut batch.actions),
            Input::Click(click) => {
                if matches!(click, Click::Up { dragged: false, .. }) {
                    self.minimize_probe.arm(now);
                }
                if let Some(tiler) = &mut self.tiler
                    && self.world.is_synced()
                {
                    tiler.on_click(&self.world, self.cid, click);
                }
            }
            Input::CloseWindow(id) => {
                if let Some(app) = self.world.window(id).and_then(|w| self.apps.get(&w.pid)) {
                    app.close(id);
                }
            }
            Input::CheckMinimized => self.minimize_probe.arm(now),
            Input::Bridge(reply) => self.bridge_reply(reply, &mut batch.actions),
            Input::Cover(reply) => self.cover_reply(reply),
            Input::Focused { id } => {
                if let Some(tiler) = &mut self.tiler {
                    tiler.focused(id, &self.borders);
                }
            }
        }
    }

    /// After the batch's events, on the same feed: what the IPC server asked of it.
    fn answer_ipc(&self, states: Vec<u64>, dispatched: Vec<Dispatched>) {
        if let Some(tiler) = &self.tiler {
            tiler.answer_ipc(&self.world, states, dispatched);
        }
    }

    fn bridge_reply(&mut self, reply: crate::bridge::Reply, actions: &mut Vec<Action>) {
        let Some(tiler) = &mut self.tiler else {
            return;
        };
        let placer = &mut tiler.placer;
        let mut placed = Vec::new();
        placer.reply(reply, &self.apps, Instant::now(), &mut placed);
        placed.extend(placer.take_slow());
        tiler.take_placed(&self.world, placed, actions);
    }

    /// Only once the windows are laid out: a swipe moves the camera of a layout.
    /// Meanwhile (the displays settling) a swipe under way is given up, its end
    /// included, so that nothing stays held for it.
    fn scroll(&mut self, event: meguri_sys::input::ScrollEvent, actions: &mut Vec<Action>) {
        let live = self.live();
        if let Some(tiler) = &mut self.tiler {
            if live {
                tiler.on_scroll(&self.world, event, actions);
            } else {
                tiler.abandon_swipe();
            }
        }
    }

    fn cover_reply(&mut self, reply: cover::Reply) {
        if matches!(reply, cover::Reply::Failed { .. })
            && let Some(covers) = &mut self.covers
        {
            covers.failed();
        }
        if let Some(tiler) = &mut self.tiler {
            tiler.placer.cover_reply(reply);
        }
    }

    fn process(&mut self, mut batch: Batch, taken: Taken) {
        let begin = taken.at;
        if let Some(tiler) = &mut self.tiler {
            tiler.expire(&self.world, begin, &mut batch.actions);
        }
        self.settle_displays(begin, &mut batch);
        let check_minimized = self.minimize_probe.take_due(begin);
        if check_minimized && self.world.is_synced() {
            self.world.refresh_visible();
        }
        let (listing, query) = self.read_windows(begin, &mut batch.changes);
        let commands = std::mem::take(&mut batch.commands);
        let drags = std::mem::take(&mut batch.drags);
        let layout = self.tile(&batch.changes, commands, drags, &mut batch.actions);
        if let Some(tiler) = &self.tiler {
            let (world, tiling) = (&self.world, &tiler.tiling);
            self.waits.ran(&batch.actions, |token, command, effect| {
                batch
                    .dispatched
                    .push(Dispatched::new(world, tiling, token, command, effect));
            });
        }
        let live = self.live();
        if let Some(tiler) = &mut self.tiler {
            if layout.is_some() {
                tiler.laid_out(&self.world, batch.quit.is_some());
            }
            if live {
                tiler.follow_mouse(&self.world, &batch.moves, &mut batch.actions);
            }
            tiler.raise_in_apps(&self.apps);
        }
        if let ClockUpdate::Screen(screen) = std::mem::take(&mut batch.clock) {
            self.refresh_clock(screen);
        }
        self.dress_windows(&batch);
        self.arm_retry(Instant::now());
        let stats = BatchStats {
            inputs: taken.inputs,
            stale: batch.stale,
            queue_delay: taken.queue_delay,
            listing,
            query,
            layout,
            processing: begin.elapsed(),
        };
        // After the pointer had its say on the focus. Without a change nor a layout,
        // no window nor workspace changed: only the focus is compared.
        if let Some(tiler) = &mut self.tiler {
            if layout.is_none() && batch.changes.is_empty() {
                tiler.observe_pointer(&self.world);
            } else {
                tiler.observe_focus(&self.world);
            }
        }
        self.answer(batch.queries);
        self.answer_ipc(batch.ipc_states, batch.dispatched);
        if let Some(code) = batch.quit {
            self.quit(code, &mut batch.actions);
        }
        self.output
            .batch(&self.world, &batch.changes, &batch.actions, &stats);
        if let Some(code) = batch.quit {
            self.exit(code);
        }
    }

    /// Waits for the initial sync, so the first layout sees every window; commands
    /// from before it wait too (drags from before it are dropped). Nor while the
    /// displays settle: what is on them is about to change. The drags wait too then,
    /// so a button let go meanwhile still ends its drag.
    fn tile(
        &mut self,
        changes: &[Change],
        commands: Vec<(Command, Option<WindowId>)>,
        drags: Vec<Drag>,
        actions: &mut Vec<Action>,
    ) -> Option<Duration> {
        let Some(tiler) = self.tiler.as_mut() else {
            // The IPC sink is the tiler's: a core that does not tile has none to
            // answer on, and the server times waited dispatches out itself.
            self.waits.dropped(commands.len());
            return None;
        };
        if !self.world.is_synced() {
            tiler.defer(commands, None);
            return None;
        }
        if self.settling.holding() {
            tiler.defer(commands, Some(drags));
            return None;
        }
        let scene = Scene {
            cid: self.cid,
            world: &self.world,
            apps: &self.apps,
            borders: &self.borders,
            own_windows: self.borders.is_some() || self.covers.is_some(),
        };
        tiler.tile(&scene, changes, commands, drags, actions)
    }

    /// Gives the windows what goes with where they are shown: their alpha, the frame
    /// of a motion or drag, their stand-ins, sublevels, shadows, borders and order.
    fn dress_windows(&mut self, batch: &Batch) {
        let now = Instant::now();
        let synced = self.world.is_synced();
        if let Some(tiler) = &mut self.tiler {
            if synced {
                tiler.rest_windows(&self.world);
            }
            if tiler.take_frame_owed(&self.world, now) {
                tiler.show_frame(&self.world, now, &mut self.borders);
            }
        }
        self.flush_covers(now);
        let Some(tiler) = &mut self.tiler else {
            return;
        };
        if synced {
            tiler.layer_windows(&self.world, &self.borders);
            tiler.shade_windows(&self.world);
        }
        if let Some(borders) = &mut self.borders {
            tiler.update_borders(borders, &self.world, &batch.restack, now);
        }
        tiler.keep_floats_in_front(
            &self.world,
            self.cid,
            &self.borders,
            &batch.restack,
            &batch.changes,
            &batch.actions,
        );
        tiler.decorate(&self.world, self.cid, &batch.restack);
        self.sync_clock();
        if let Some(tiler) = &self.tiler {
            tiler.update_keys(&self.world);
        }
    }

    fn answer(&self, queries: Vec<mpsc::Sender<Arc<Snapshot>>>) {
        if queries.is_empty() {
            return;
        }
        let snapshot = Arc::new(match &self.tiler {
            Some(tiler) => Snapshot::new(&self.world, &tiler.tiling, &tiler.history),
            None => Snapshot::displays(&self.world),
        });
        for reply in queries {
            let _ = reply.send(snapshot.clone());
        }
    }

    /// The border width stays as it started, and animations cannot start without
    /// frames from the start (they need a restart).
    fn configure(&mut self, settings: config::Settings) {
        let Some(tiler) = &mut self.tiler else {
            return;
        };
        let style = tiler.configure(settings);
        let animates = tiler.placer.animates();
        if let (Some(borders), Some(style)) = (&mut self.borders, style) {
            let fade = if animates {
                style.fade
            } else {
                meguri_core::Animation {
                    duration: Duration::ZERO,
                    ..style.fade
                }
            };
            borders.set_style(Style { fade, ..style });
        }
    }

    fn quit(&mut self, code: i32, actions: &mut Vec<Action>) {
        if let Some(tiler) = &mut self.tiler {
            actions.push(Action::Unparked(tiler.stop(&self.world, code)));
            // Best effort: the socket closing is what tells the clients.
            if let Some(ipc) = &tiler.ipc {
                ipc.send(IpcFeed::Shutdown);
            }
        }
    }

    fn exit(&mut self, code: i32) -> ! {
        if self.tiler.as_mut().is_some_and(Tiler::hand_exit_to_bridge) {
            // The bridge thread exits the process; wait for it here.
            loop {
                thread::park();
            }
        }
        crate::run::exit(code)
    }

    /// Only then is anything laid out, placed or focused.
    fn live(&self) -> bool {
        self.world.is_synced() && !self.settling.holding()
    }

    fn live_tiler(&self) -> Option<&Tiler> {
        self.tiler.as_ref().filter(|_| self.live())
    }

    fn has_pending_work(&self) -> bool {
        let now = Instant::now();
        self.settling.deadline().is_some_and(|at| at <= now)
            || self.minimize_probe.deadline().is_some_and(|at| at <= now)
            || self.world.wants_listing()
            || self.world.has_pending_reads()
            || self.subscription.failed
            || self.live_tiler().is_some_and(|t| t.due(now))
            || self.tiler.as_ref().is_some_and(|t| t.placer.frame_due(now))
            || self
                .borders
                .as_ref()
                .and_then(Borders::tick_deadline)
                .is_some_and(|at| at <= now)
    }

    /// `at`: when the display shows the frame.
    fn frame(&mut self, at: Instant) {
        if let Some(tiler) = &mut self.tiler {
            tiler.show_frame(&self.world, at, &mut self.borders);
        }
        self.flush_covers(Instant::now());
        if let Some(borders) = &mut self.borders {
            borders.tick(at);
        }
        self.sync_clock();
        self.arm_retry(Instant::now());
    }

    fn flush_covers(&mut self, now: Instant) {
        let Some(tiler) = &mut self.tiler else {
            return;
        };
        tiler.placer.resize_unblocked(&self.apps, now);
        let ops = tiler.placer.take_cover_ops();
        if let Some(covers) = &mut self.covers
            && !covers.send(ops)
        {
            self.covers = None;
            tiler.placer.disable_covers();
            tiler.placer.resize_unblocked(&self.apps, now);
        }
    }

    fn refresh_clock(&mut self, screen: Option<Screen>) {
        if !self.tiler.as_ref().is_some_and(|t| t.placer.animates()) {
            return;
        }
        let core = (self as *mut Self).cast();
        replace_clock(&mut self.clock, core, screen);
        self.sync_clock();
    }

    fn sync_clock(&self) {
        if let (Some(clock), Some(tiler)) = (&self.clock, &self.tiler) {
            clock.run(
                tiler.placer.animating() || self.borders.as_ref().is_some_and(Borders::fading),
            );
        }
    }

    fn arm_retry(&self, now: Instant) {
        let Some(retry) = &self.retry else {
            return;
        };
        let owed = [
            (self.world.wants_listing(), &self.listing),
            (self.world.has_pending_reads(), &self.query),
            (self.subscription.failed, &self.subscription.backoff),
        ];
        let placement = self
            .live_tiler()
            .and_then(|t| t.wake(now))
            .into_iter()
            .chain(self.settling.deadline())
            .chain(self.minimize_probe.deadline())
            .min()
            .map(|at| at.saturating_duration_since(now));
        let frames = self
            .tiler
            .as_ref()
            .and_then(|t| t.placer.frame_deadline())
            .into_iter()
            .chain(self.borders.as_ref().and_then(Borders::tick_deadline))
            .min()
            .map(|at| at.saturating_duration_since(now));
        if let Some(wait) = owed
            .iter()
            .filter(|(owed, _)| *owed)
            .map(|(_, backoff)| backoff.wait(now))
            .chain(placement)
            .chain(frames)
            .min()
        {
            retry.arm(wait);
        }
    }

    fn is_current(&self, source: Source) -> bool {
        match source {
            Source::Platform => true,
            Source::App { pid, generation } => self
                .apps
                .get(&pid)
                .is_some_and(|handle| handle.generation() == generation),
        }
    }
}

fn replace_clock(slot: &mut Option<Clock>, core: *mut Core, screen: Option<Screen>) {
    objc2::rc::autoreleasepool(|_| {
        *slot = None;
        if let Some(screen) = screen {
            // SAFETY: the core is leaked and never moves (`run`), so `core` outlives
            // the clock, and `tick` runs on this thread's run loop.
            *slot = Some(unsafe { Clock::install(&screen, core.cast(), tick) });
        }
    });
}

fn drain_or_abort(info: *mut c_void) {
    // SAFETY: `info` is the leaked core, only ever touched on this thread, and run
    // loop callbacks never overlap.
    let core = unsafe { &mut *info.cast::<Core>() };
    if catch_unwind(AssertUnwindSafe(|| core.drain())).is_err() {
        // The world may be half-updated; continuing would act on a wrong model.
        std::process::abort();
    }
}

unsafe extern "C-unwind" fn perform(info: *mut c_void) {
    drain_or_abort(info);
}

unsafe extern "C-unwind" fn fire(_timer: *mut CFRunLoopTimer, info: *mut c_void) {
    drain_or_abort(info);
}

unsafe fn tick(info: *mut c_void, at: Instant) {
    // SAFETY: as in `drain_or_abort`; the display link fires on the same run loop.
    let core = unsafe { &mut *info.cast::<Core>() };
    if catch_unwind(AssertUnwindSafe(|| core.frame(at))).is_err() {
        std::process::abort();
    }
}
