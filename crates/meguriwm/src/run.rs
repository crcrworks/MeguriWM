//! On SIGHUP, SIGINT or SIGTERM, the windows parked by workspace switches are put
//! back first; a second signal, or [`STOP_PATIENCE`] passing, ends the process at once.

use crate::{
    bridge,
    clock::Screen,
    config::{self, keymap::Tap},
    core::{self, Handles, Tiler},
    debug::{self, Printer},
    decor::{
        Decorations, GroupBarHitMap, Hud,
        groupbar::ScrollStepper,
        hud::{self, Spec},
    },
    input, ipc,
    observe::{server, workspace},
    place::Placer,
    session::{self, Saver},
};
use meguri_core::{
    Command, GroupCommand, Pid, Point, Rect, ReservedMap, Scope, Settings, Tiling, WindowId,
};
use meguri_dock::{BUILD_ID, DockBridge, DockClient, Error, Preflight, Result, SudoMode};
use meguri_ipc::ErrorCode;
use meguri_sys::{
    ax,
    input::{self as sys_input, GroupBarEvent, Modifiers, ScrollTapHandle},
    signal::Termination,
    skylight,
    thread::{Qos, set_current_qos},
};
use objc2::MainThreadMarker;
use objc2_core_foundation::CFRunLoop;
use std::{
    io::Write as _,
    path::PathBuf,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU8, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

/// How long stopping may take before the process ends anyway: writing the session
/// waits at most 500 ms ([`crate::session`]), and putting the parked windows back is
/// one move request, which times out after 2 s.
pub const STOP_PATIENCE: Duration = Duration::from_secs(3);

/// Ends the process with `code`. Threads may race to end it (the bridge thread done
/// putting windows back, a second signal, [`STOP_PATIENCE`]); `exit` must run once,
/// so the others wait for it.
pub fn exit(code: i32) -> ! {
    static EXITING: AtomicBool = AtomicBool::new(false);
    if !EXITING.swap(true, Ordering::SeqCst) {
        ipc::cleanup_socket();
        std::process::exit(code);
    }
    loop {
        thread::park();
    }
}

/// `eprintln!` panics when standard error is gone, which would end the thread before
/// it ends the process.
pub fn warn(message: std::fmt::Arguments) {
    let _ = writeln!(std::io::stderr(), "meguriwm: {message}");
}

#[derive(Debug, Default)]
pub struct Options {
    pub manage: Vec<String>,
    pub exclude: Vec<String>,
    pub area: Option<Rect>,
    /// Instead of the real pointer, which is then never moved: for tests, so the layout
    /// neither depends on the mouse nor moves it.
    pub pointer: Option<Point>,
    pub keys: bool,
    pub commands_stdin: bool,
    pub config: Option<std::path::PathBuf>,
    pub redact: bool,
    pub no_animations: bool,
    pub no_borders: bool,
    /// Resize by scaling, as without the bridge's clipping, whatever the config says.
    pub no_clip: bool,
    /// Show resize drags by the borders alone until they end, whatever the config
    /// says.
    pub drag_outline: bool,
    pub state: Option<std::path::PathBuf>,
    pub no_restore: bool,
    /// The IPC socket, instead of $MEGURIWM_SOCKET or the per-user default.
    pub socket: Option<PathBuf>,
}

pub fn run(options: Options) -> Result<()> {
    let mtm = MainThreadMarker::new()
        .ok_or_else(|| Error::Precondition("run must start on the main thread".into()))?;
    Preflight::inspect()?.validate()?;
    if !ax::is_trusted() {
        return Err(Error::Precondition(if terminal() {
            "Accessibility access is not granted. Allow the app that runs meguriwm \
             (for example the terminal) in System Settings > Privacy & Security > \
             Accessibility"
                .into()
        } else {
            // Under launchd the grant is the app bundle's ([`crate::bundle`]).
            let exe = exe();
            match crate::bundle::app_of(std::path::Path::new(&exe)) {
                Some(app) => format!(
                    "Accessibility access is not granted to {}. Add it with + in System \
                     Settings > Privacy & Security > Accessibility",
                    app.display()
                ),
                None => format!(
                    "Accessibility access is not granted to {exe}. Add it with + in System \
                     Settings > Privacy & Security > Accessibility (again after every \
                     rebuild), or run it with `meguriwm service install`, which makes an \
                     app bundle that keeps it"
                ),
            }
        }));
    }
    let hud = std::sync::Arc::new(Hud::new());
    // Known before the config loads: what its top level `exec`s already gets
    // `MEGURIWM_SOCKET`.
    let socket_path = meguri_ipc::resolve_socket_path(options.socket.as_deref());
    let config = config::start(
        options.config.clone(),
        config::Overrides {
            no_animations: options.no_animations,
            no_borders: options.no_borders,
            no_clip: options.no_clip,
            drag_outline: options.drag_outline,
        },
        hud.clone(),
        Some(socket_path.clone()),
    )
    .map_err(|e| Error::Precondition(format!("config: {e}")))?;
    let settings = config.settings.clone();
    let dock = bridge::check(connect_dock(sudo_mode())?)?;
    let mut screen = None;
    let animation = if settings.animation.is_none() {
        None
    } else if !dock.hello().can_update() {
        eprintln!(
            "meguriwm: the Dock bridge could not resolve the SkyLight transform function; \
             windows are placed without animations"
        );
        None
    } else {
        screen = Screen::fastest(mtm);
        if screen.is_none() {
            eprintln!(
                "meguriwm: no screen to take frames from; windows are placed without animations"
            );
        }
        screen.as_ref().and(settings.animation)
    };
    let mut tiling = Tiling::new(
        if options.manage.is_empty() {
            Scope::all(options.exclude, Pid(std::process::id() as i32))
        } else {
            Scope::bundles(options.manage)
        },
        Settings {
            area: options.area,
            border: settings.border.map_or(0.0, |b| b.width),
        },
    );
    let state = session::locate(options.state.clone());
    if state.is_none() {
        eprintln!("meguriwm: no home to keep the session in; it is not saved");
    }
    if !options.no_restore
        && let Some(path) = &state
        && let Some(saved) = session::load(path)
    {
        eprintln!(
            "meguriwm: taking up the session of {} windows from {}",
            saved.windows.len(),
            path.display()
        );
        tiling.resume(saved);
    }
    match options.pointer {
        Some(at) => tiling.set_pointer(Box::new(move || Some(at))),
        None => tiling.set_pointer(Box::new(|| {
            meguri_sys::input::pointer().map(|p| Point { x: p.x, y: p.y })
        })),
    }
    // `--no-clip` shows every resize scaled, and leaves windows uncut to their
    // viewports; `meguriwm.resize.scale` takes the clip of resizes alone away, which
    // the core applies as it configures (as on a reload). Both flags go through
    // `config::Overrides` too, so that a reload's `settings` still carries them and
    // `Tiler::configure` does not put the config's values back over them.
    let placer = Placer::new(dock, animation, options.no_clip, options.drag_outline);
    let (mut tiler, handles) = Tiler::new(tiling, placer);
    let Handles {
        keys_active,
        left_ours,
        follows,
        scroll,
        click_super,
        plain,
        groupbars,
    } = handles;
    tiler.warps = options.pointer.is_none();
    // Drawn on this thread once `workspace::run` runs its run loop.
    tiler.decorations = Some(Decorations::start(mtm, hud.clone()));
    let started = config.tx.clone();
    tiler.on_start = Some(Box::new(move || {
        let _ = started.send(config::Msg::Started);
    }));
    let events = config.tx.clone();
    tiler.on_event = Some(Box::new(move |event| {
        if event.reaches_config() {
            let _ = events.send(config::Msg::CoreEvent(event));
        }
    }));
    let core_slot = Arc::new(OnceLock::new());
    let pending_reserved = Arc::new(Mutex::new(None));
    // Bound to the end of `run`, which never returns: dropping it stops the server.
    let mut _server = ipc::spawn(
        socket_path,
        Box::new(IpcBackend {
            inbox: core_slot.clone(),
            pending_reserved: pending_reserved.clone(),
            config: config.tx.clone(),
            hud: hud.clone(),
        }),
        String::new(),
    )
    .map_err(|e| Error::Precondition(format!("IPC server: {e}")))?;
    _server.keep_until_exit();
    let sink = _server.sink();
    tiler.ipc = Some(sink.clone());
    let _ = config.tx.send(config::Msg::AttachIpc(sink));
    if let Some(path) = state {
        match Saver::spawn(path) {
            Ok(saver) => tiler.saver = Some(saver),
            Err(e) => eprintln!("meguriwm: the session is not saved: {e}"),
        }
    }
    let cid = skylight::main_connection();
    // Resolve ScreenCaptureKit's IOSurface capture symbol on the main thread before
    // `meguri-covers` starts, so framework `+load`/static initializers run here.
    let _ = meguri_sys::overlay::capture::iossck_supported();
    let printer = Printer::new(
        debug::Mode::Watch,
        debug::Options {
            redact: options.redact,
        },
    );
    let termination = Termination::take()
        .map_err(|e| Error::Precondition(format!("taking termination signals: {e}")))?;
    let inbox = core::tile(cid, tiler, screen, settings, Box::new(printer))
        .map_err(|e| Error::Precondition(format!("core thread: {e}")))?;
    let _ = core_slot.set(inbox.clone());
    if let Some(reserved) = pending_reserved
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
    {
        inbox.set_reserved(reserved);
    }
    let stopper = inbox.clone();
    thread::Builder::new()
        .name("meguri-signals".into())
        .spawn(move || {
            let (sig, times) = termination.wait();
            let code = 128 + sig;
            if times > 1 {
                exit(code);
            }
            stopper.quit(code);
            thread::spawn(move || {
                thread::sleep(STOP_PATIENCE);
                warn(format_args!(
                    "stopping took over {STOP_PATIENCE:?}; exiting"
                ));
                exit(code)
            });
            termination.wait();
            exit(code)
        })
        .map_err(|e| Error::Precondition(format!("signal thread: {e}")))?;
    server::register(cid, inbox.clone()).map_err(Error::Precondition)?;
    let _ = config.tx.send(config::Msg::Attach(inbox.clone()));
    let bar_left = left_ours.clone();
    if options.keys {
        input::spawn_keys(
            inbox.clone(),
            keys_active,
            left_ours,
            follows,
            plain,
            config.tap.clone(),
            config.tx.clone(),
        )
        .map_err(Error::Precondition)?;
    }
    // Without them only swipes and wheel notches over tapes are lost, and a click on
    // a column partly in view leaves it there.
    let bars = GroupBarTap {
        bars: groupbars,
        left: bar_left,
    };
    if let Err(e) = spawn_scroll_taps(
        inbox.clone(),
        scroll,
        click_super,
        bars,
        options.keys,
        config.tap.clone(),
    ) {
        warn(format_args!("{e}"));
    }
    if options.commands_stdin {
        input::spawn_stdin(inbox.clone())
            .map_err(|e| Error::Precondition(format!("command input: {e}")))?;
    }
    workspace::run(mtm, cid, inbox)
}

struct GroupBarTap {
    bars: Arc<Mutex<GroupBarHitMap>>,
    left: Arc<std::sync::atomic::AtomicBool>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum BarTake {
    Swallow,
    Command(Command),
    Close(WindowId),
}

fn on_groupbar(
    inbox: &core::Inbox,
    bars: &Mutex<GroupBarHitMap>,
    sup: Modifiers,
    takes_mouse: impl Fn(u32, Modifiers) -> bool,
    stepper: &mut ScrollStepper,
    event: GroupBarEvent,
) -> bool {
    let take = groupbar_take(
        &bars.lock().unwrap_or_else(|e| e.into_inner()),
        sup,
        takes_mouse,
        stepper,
        event,
    );
    match take {
        None => return false,
        Some(BarTake::Swallow) => {}
        Some(BarTake::Command(command)) => inbox.command(command, None),
        Some(BarTake::Close(id)) => inbox.close_window(id),
    }
    true
}

/// Whether a mouse binding takes a press of `button` (0 left, 1 right) with these
/// modifiers.
fn mouse_binds(tap: &Mutex<Tap>) -> impl Fn(u32, Modifiers) -> bool + '_ {
    |button, modifiers| {
        tap.lock()
            .unwrap_or_else(|e| e.into_inner())
            .grab(button, modifiers)
            .is_some()
    }
}

/// What a press or scroll on a group bar does, as Hyprland's
/// `CHyprGroupBarDecoration`: a left press on a tab shows and focuses it (between
/// tabs, the one shown), a middle press closes its window
/// (`middle_click_close`), and a scroll goes through the tabs (`scrolling`),
/// leaving the focus where it is. A press a mouse binding takes (`takes_mouse`:
/// its button and modifiers) is the binding's, as Hyprland runs those before the
/// decorations; with `meguriwm.super` held, a press or scroll is the drag's or
/// the tape's. `None` lets the event through.
fn groupbar_take(
    bars: &GroupBarHitMap,
    sup: Modifiers,
    takes_mouse: impl Fn(u32, Modifiers) -> bool,
    stepper: &mut ScrollStepper,
    event: GroupBarEvent,
) -> Option<BarTake> {
    if bars.is_empty() {
        return None;
    }
    let held = |m: Modifiers| !sup.is_empty() && m.contains(sup);
    let point = |p: objc2_core_foundation::CGPoint| Point { x: p.x, y: p.y };
    match event {
        GroupBarEvent::LeftClick { at, modifiers } => {
            if held(modifiers) || takes_mouse(0, modifiers) {
                return None;
            }
            let at = point(at);
            let hit = bars.hit_tab(at).or_else(|| bars.hit_current(at))?;
            stepper.reset();
            Some(BarTake::Command(Command::Group(
                GroupCommand::FocusMember {
                    group: hit.group,
                    index: hit.index,
                },
            )))
        }
        GroupBarEvent::MiddleClick { at } => {
            let at = point(at);
            if !bars.on_bar(at) {
                return None;
            }
            stepper.reset();
            Some(
                match bars.hit_tab(at).filter(|_| bars.middle_click_close()) {
                    Some(hit) => BarTake::Close(hit.window),
                    None => BarTake::Swallow,
                },
            )
        }
        GroupBarEvent::Scroll(scroll) => {
            if held(scroll.modifiers) {
                return None;
            }
            let bar = bars.hit_scroll(point(scroll.location))?;
            Some(match stepper.step(bar, &scroll) {
                Some(index) => BarTake::Command(Command::Group(GroupCommand::SwitchMember {
                    group: bar.group,
                    index,
                })),
                None => BarTake::Swallow,
            })
        }
    }
}

/// The scroll tap (with `keys`: like the key tap, it swallows input), the group bar
/// tap and the click watcher, on a thread of their own so none waits on the key
/// tap's handling.
fn spawn_scroll_taps(
    inbox: Arc<core::Inbox>,
    scroll: ScrollTapHandle,
    click_super: Arc<AtomicU8>,
    bars: GroupBarTap,
    keys: bool,
    tap: Arc<Mutex<Tap>>,
) -> std::result::Result<(), String> {
    let (ready_tx, ready_rx) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("meguri-scroll".into())
        .spawn(move || {
            set_current_qos(Qos::UserInteractive);
            let mut installed = 0;
            if keys {
                let scrolls = inbox.clone();
                match sys_input::install_scroll_tap(scroll, Box::new(move |e| scrolls.scroll(e))) {
                    Ok(()) => installed += 1,
                    Err(e) => warn(format_args!(
                        "no tap for scrolling ({e}); tapes are not swiped"
                    )),
                }
            }
            let (taps, sup) = (inbox.clone(), click_super.clone());
            let mut stepper = ScrollStepper::default();
            let on_bar = Box::new(move |e| {
                let sup = Modifiers(sup.load(Ordering::Relaxed));
                on_groupbar(&taps, &bars.bars, sup, mouse_binds(&tap), &mut stepper, e)
            });
            match sys_input::install_groupbar_tap(bars.left, on_bar) {
                Ok(()) => installed += 1,
                Err(e) => warn(format_args!(
                    "no tap for group bars ({e}); their tabs are not clicked nor scrolled"
                )),
            }
            // A press with `meguriwm.super` held is the drag tap's.
            let skips = Box::new(move |held: Modifiers| {
                let sup = Modifiers(click_super.load(Ordering::Relaxed));
                !sup.is_empty() && held.contains(sup)
            });
            match sys_input::install_click_tap(skips, Box::new(move |c| inbox.click(c))) {
                Ok(()) => installed += 1,
                Err(e) => warn(format_args!(
                    "no tap for clicks ({e}); a click does not bring a column into view"
                )),
            }
            let _ = ready_tx.send(());
            if installed > 0 {
                CFRunLoop::run();
            }
        })
        .map_err(|e| format!("spawn scroll thread: {e}"))?;
    ready_rx
        .recv()
        .map_err(|_| "scroll thread exited during setup".to_owned())
}

/// What the IPC server reaches: the core once it is attached, the config thread
/// and the HUD.
struct IpcBackend {
    inbox: Arc<OnceLock<Arc<core::Inbox>>>,
    pending_reserved: Arc<Mutex<Option<ReservedMap>>>,
    config: mpsc::Sender<config::Msg>,
    hud: Arc<Hud>,
}

/// How long an IPC notification shows without `duration_ms`.
const NOTIFY_DURATION: Duration = Duration::from_secs(5);

impl IpcBackend {
    fn core(&self) -> std::result::Result<&core::Inbox, (ErrorCode, String)> {
        self.inbox
            .get()
            .map(|i| &**i)
            .ok_or_else(|| (ErrorCode::Starting, "the core is not attached yet".into()))
    }

    fn config(&self, msg: config::Msg) -> std::result::Result<(), (ErrorCode, String)> {
        self.config
            .send(msg)
            .map_err(|_| (ErrorCode::ShuttingDown, "the config thread is gone".into()))
    }
}

impl ipc::Backend for IpcBackend {
    fn request_state(&self, token: u64) -> std::result::Result<(), (ErrorCode, String)> {
        self.core()?.ipc_state(token);
        Ok(())
    }

    fn dispatch_core(
        &self,
        token: u64,
        command: Command,
        subject: Option<WindowId>,
        wait: bool,
    ) -> std::result::Result<(), (ErrorCode, String)> {
        self.core()?.ipc_dispatch(token, command, subject, wait);
        Ok(())
    }

    fn set_reserved(&self, reserved: ReservedMap) {
        let mut pending = self
            .pending_reserved
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Ok(core) = self.core() {
            *pending = None;
            core.set_reserved(reserved);
        } else {
            *pending = Some(reserved);
        }
    }

    fn set_submap(&self, token: u64, name: String) -> std::result::Result<(), (ErrorCode, String)> {
        self.config(config::Msg::SetSubmap { token, name })
    }

    fn reload_config(&self) -> std::result::Result<(), (ErrorCode, String)> {
        self.config(config::Msg::Reload)
    }

    fn notify(
        &self,
        text: String,
        color: Option<u32>,
        duration_ms: Option<u64>,
        icon: Option<i32>,
    ) -> std::result::Result<(), (ErrorCode, String)> {
        let icon = match icon {
            None => hud::NO_ICON,
            Some(i) => u8::try_from(i)
                .ok()
                .filter(|i| *i <= hud::NO_ICON)
                .ok_or_else(|| {
                    (
                        ErrorCode::InvalidArgs,
                        format!("icon {i} is not one of 0 to {}", hud::NO_ICON),
                    )
                })?,
        };
        let timeout = duration_ms.map_or(NOTIFY_DURATION, Duration::from_millis);
        self.hud.stack().create(
            Spec {
                text,
                timeout,
                icon,
                color: color.unwrap_or(0),
                font_size: hud::FONT_SIZE,
            },
            std::time::Instant::now(),
        );
        self.hud.changed();
        Ok(())
    }
}

pub fn connect_dock(sudo: SudoMode) -> Result<DockClient> {
    match DockClient::connect() {
        Ok(client) if client.hello().build_id == BUILD_ID => return Ok(client),
        // Without a terminal, sudo can inject only if it needs no password: do not
        // stop a bridge that may then not be replaced.
        Ok(client) if matches!(sudo, SudoMode::NonInteractive) => {
            return Err(Error::Precondition(format!(
                "Dock runs the bridge of build {}, not {BUILD_ID}, and with no terminal \
                 sudo cannot ask for the password to replace it. {}",
                client.hello().build_id,
                inject_hint()
            )));
        }
        Ok(client) => {
            eprintln!(
                "meguriwm: Dock runs the bridge of build {}; replacing it with {BUILD_ID}",
                client.hello().build_id
            );
            drop(client);
            DockBridge::stop()?;
        }
        Err(_) if matches!(sudo, SudoMode::Interactive) => {
            eprintln!("meguriwm: injecting the Dock bridge (sudo asks for the password)")
        }
        Err(_) => eprintln!("meguriwm: injecting the Dock bridge"),
    }
    DockBridge::ensure_injected(sudo).map_err(|e| match e {
        Error::PasswordRequired => Error::Precondition(format!("{e}. {}", inject_hint())),
        e => e,
    })
}

/// Names the binary by its path: a `meguriwm` found on PATH may be another build,
/// whose bridge this one would not take.
fn inject_hint() -> String {
    format!(
        "Run `{} dock inject --replace` in a terminal (for the launchd agent, `meguriwm \
         service start` does it); a waiting agent starts again by itself once it is there",
        exe()
    )
}

fn exe() -> String {
    std::env::current_exe()
        .and_then(std::fs::canonicalize)
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "meguriwm".into())
}

/// Whether the process has a controlling terminal, which launchd never gives.
fn terminal() -> bool {
    std::fs::File::open("/dev/tty").is_ok()
}

pub fn sudo_mode() -> SudoMode {
    if terminal() {
        SudoMode::Interactive
    } else {
        SudoMode::NonInteractive
    }
}

pub fn parse_point(s: &str) -> Option<Point> {
    match numbers(s)?[..] {
        [x, y] => Some(Point { x, y }),
        _ => None,
    }
}

fn numbers(s: &str) -> Option<Vec<f64>> {
    s.split(',')
        .map(|p| p.trim().parse().ok().filter(|v: &f64| v.is_finite()))
        .collect()
}

/// Parses `x,y,w,h` (global top-left points).
pub fn parse_area(s: &str) -> Option<Rect> {
    match numbers(s)?[..] {
        [x, y, w, h] if w > 0.0 && h > 0.0 => Some(Rect::new(x, y, w, h)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{
        keymap::{Action, Bind, Dsp, Flags, Keymap},
        keys::Trigger,
    };
    use crate::decor::groupbar::{GroupBarSpec, GroupBarTab};
    use meguri_core::{Grab, GroupBarConfig, GroupId};
    use meguri_sys::input::{MomentumPhase, ScrollEvent, ScrollPhase};
    use objc2_core_foundation::CGPoint;
    use std::time::Instant;

    fn bars() -> GroupBarHitMap {
        let spec = GroupBarSpec {
            group_id: GroupId(4),
            anchor: WindowId(2),
            frame: Rect::new(0.0, 30.0, 900.0, 20.0),
            scale: 2.0,
            space: Some(7),
            level: 0,
            sublevel: 0,
            locked: false,
            focused: false,
            tabs: (1..=3)
                .map(|id| GroupBarTab {
                    window: WindowId(id),
                    title: String::new(),
                    active: id == 2,
                })
                .collect(),
        };
        GroupBarHitMap::new(&[spec], &GroupBarConfig::default(), |_| Vec::new())
    }

    fn drag_bind(mods: Modifiers, button: u32) -> Tap {
        Tap::new(Arc::new(Keymap {
            generation: 1,
            binds: vec![Bind {
                id: 0,
                submap: String::new(),
                reset: None,
                mods,
                trigger: Trigger::Mouse(button),
                flags: Flags::default(),
                action: Action::Dsp(Dsp::Drag(Grab::Move)),
            }],
        }))
    }

    const FIRST_TAB: CGPoint = CGPoint { x: 10.0, y: 40.0 };

    #[test]
    fn a_press_a_mouse_binding_takes_goes_to_it_not_to_the_bar() {
        let tap = Mutex::new(drag_bind(Modifiers::CONTROL, 0));
        let bars = bars();
        let mut stepper = ScrollStepper::default();
        let mut press = |modifiers| {
            groupbar_take(
                &bars,
                Modifiers::OPTION,
                mouse_binds(&tap),
                &mut stepper,
                GroupBarEvent::LeftClick {
                    at: FIRST_TAB,
                    modifiers,
                },
            )
        };
        assert_eq!(press(Modifiers::CONTROL), None, "CTRL + mouse:0 is bound");
        assert_eq!(press(Modifiers::OPTION), None, "meguriwm.super: the drag's");
        assert_eq!(
            press(Modifiers::default()),
            Some(BarTake::Command(Command::Group(
                GroupCommand::FocusMember {
                    group: GroupId(4),
                    index: 0,
                }
            )))
        );
        assert_eq!(
            press(Modifiers::SHIFT),
            Some(BarTake::Command(Command::Group(
                GroupCommand::FocusMember {
                    group: GroupId(4),
                    index: 0,
                }
            ))),
            "no binding of SHIFT"
        );
    }

    #[test]
    fn a_scroll_on_a_bar_switches_its_tab_without_taking_the_focus() {
        let tap = Mutex::new(Tap::default());
        let bars = bars();
        let mut stepper = ScrollStepper::default();
        let scroll = |modifiers| {
            GroupBarEvent::Scroll(ScrollEvent {
                continuous: false,
                phase: ScrollPhase::None,
                momentum: MomentumPhase::None,
                delta_x: 0.0,
                delta_y: -1.0,
                modifiers,
                location: FIRST_TAB,
                at: Instant::now(),
            })
        };
        let sup = Modifiers::OPTION;
        assert_eq!(
            groupbar_take(
                &bars,
                sup,
                mouse_binds(&tap),
                &mut stepper,
                scroll(Modifiers::default())
            ),
            Some(BarTake::Command(Command::Group(
                GroupCommand::SwitchMember {
                    group: GroupId(4),
                    index: 2,
                }
            )))
        );
        assert_eq!(
            groupbar_take(&bars, sup, mouse_binds(&tap), &mut stepper, scroll(sup)),
            None,
            "meguriwm.super: the tape's"
        );
        let click = GroupBarEvent::LeftClick {
            at: FIRST_TAB,
            modifiers: Modifiers::default(),
        };
        groupbar_take(&bars, sup, mouse_binds(&tap), &mut stepper, click);
        assert_eq!(
            groupbar_take(
                &bars,
                sup,
                mouse_binds(&tap),
                &mut stepper,
                scroll(Modifiers::default())
            ),
            Some(BarTake::Command(Command::Group(
                GroupCommand::SwitchMember {
                    group: GroupId(4),
                    index: 2,
                }
            ))),
            "a click forgets the step pending: from the tab shown again"
        );
    }

    #[test]
    fn areas_need_four_finite_numbers_and_a_positive_size() {
        assert_eq!(
            parse_area("10, 20,300,200"),
            Some(Rect::new(10.0, 20.0, 300.0, 200.0))
        );
        for bad in [
            "",
            "1,2,3",
            "1,2,3,4,5",
            "nan,0,10,10",
            "0,inf,10,10",
            "0,0,0,10",
            "0,0,10,-1",
        ] {
            assert_eq!(parse_area(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn points_need_two_finite_numbers() {
        assert_eq!(parse_point(" -5,7.5"), Some(Point { x: -5.0, y: 7.5 }));
        for bad in ["", "1", "1,2,3", "nan,0", "0,-inf"] {
            assert_eq!(parse_point(bad), None, "{bad:?}");
        }
    }
}
