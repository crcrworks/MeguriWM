//! Native event-driven providers (`sys.*`) and the `bar.exec` runner
//! (`docs/design/bar.md` §7).
//!
//! Every provider is started lazily by [`ProviderManager::set_active`] and
//! fully torn down (timers cancelled, observers and listeners removed,
//! threads joined) as soon as it leaves the active set.

mod audio;
mod battery;
mod cf;
mod clock;
pub mod exec;
mod frontmost_app;
#[cfg(test)]
mod tests;

use std::collections::HashSet;
use std::ptr::NonNull;
use std::sync::{Arc, Mutex, PoisonError};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject};
use objc2_foundation::{NSNotification, NSNotificationCenter, NSNotificationName};

use crate::model::{ProviderEvent, ProviderKind, SysState};

pub use exec::ExecRunner;

pub(crate) type Emit = Arc<dyn Fn(ProviderEvent) + Send + Sync>;

/// A block-based `NSNotificationCenter` observer removed on drop.
pub(crate) struct Observer {
    center: Retained<NSNotificationCenter>,
    token: Retained<ProtocolObject<dyn NSObjectProtocol>>,
}

// SAFETY: `NSNotificationCenter` is documented thread-safe, and the token is
// only ever passed back to `removeObserver:`.
unsafe impl Send for Observer {}
unsafe impl Sync for Observer {}

impl Observer {
    /// Registers `f` with a `nil` queue, so it runs synchronously on the posting thread.
    pub(crate) fn add(
        center: Retained<NSNotificationCenter>,
        name: &NSNotificationName,
        f: impl Fn(&NSNotification) + Send + Sync + 'static,
    ) -> Self {
        let block = RcBlock::new(move |note: NonNull<NSNotification>| {
            // SAFETY: the notification center passes a valid notification.
            f(unsafe { note.as_ref() });
        });
        // SAFETY: the block is `Send + Sync` and the name is a valid notification name.
        let token = unsafe {
            center.addObserverForName_object_queue_usingBlock(Some(name), None, None, &block)
        };
        Self { center, token }
    }
}

impl Drop for Observer {
    fn drop(&mut self) {
        // SAFETY: `token` was returned by `addObserverForName:` on this center.
        unsafe {
            let token = &*Retained::as_ptr(&self.token).cast::<AnyObject>();
            self.center.removeObserver(token);
        }
    }
}

/// Owns the lifecycle of every native `sys.*` provider.
pub struct ProviderManager {
    emit: Emit,
    state: Arc<Mutex<SysState>>,
    clock_second: Option<clock::ClockProvider>,
    clock_minute: Option<clock::ClockProvider>,
    battery: Option<battery::BatteryProvider>,
    audio: Option<audio::AudioProvider>,
    frontmost_app: Option<frontmost_app::FrontmostAppProvider>,
}

impl ProviderManager {
    pub fn new(on_event: impl Fn(ProviderEvent) + Send + Sync + 'static) -> Self {
        let state = Arc::new(Mutex::new(SysState::default()));
        let shared = Arc::clone(&state);
        let emit: Emit = Arc::new(move |event: ProviderEvent| {
            {
                let mut s = shared.lock().unwrap_or_else(PoisonError::into_inner);
                apply_event(&mut s, &event);
            }
            on_event(event);
        });
        Self {
            emit,
            state,
            clock_second: None,
            clock_minute: None,
            battery: None,
            audio: None,
            frontmost_app: None,
        }
    }

    /// Starts newly requested providers (each emits its initial value before
    /// this returns) and stops every provider not in `active`.
    pub fn set_active(&mut self, active: HashSet<ProviderKind>) {
        let want = |k| active.contains(&k);
        let emit = &self.emit;

        toggle(
            &mut self.clock_second,
            want(ProviderKind::ClockSecond),
            || clock::ClockProvider::start(clock::Granularity::Second, Arc::clone(emit)),
        );
        toggle(
            &mut self.clock_minute,
            want(ProviderKind::ClockMinute),
            || clock::ClockProvider::start(clock::Granularity::Minute, Arc::clone(emit)),
        );
        toggle(&mut self.battery, want(ProviderKind::Battery), || {
            battery::BatteryProvider::start(Arc::clone(emit))
        });
        toggle(&mut self.audio, want(ProviderKind::Audio), || {
            audio::AudioProvider::start(Arc::clone(emit))
        });
        toggle(
            &mut self.frontmost_app,
            want(ProviderKind::FrontmostApp),
            || frontmost_app::FrontmostAppProvider::start(Arc::clone(emit)),
        );
    }

    pub fn active(&self) -> HashSet<ProviderKind> {
        [
            (ProviderKind::ClockSecond, self.clock_second.is_some()),
            (ProviderKind::ClockMinute, self.clock_minute.is_some()),
            (ProviderKind::Battery, self.battery.is_some()),
            (ProviderKind::Audio, self.audio.is_some()),
            (ProviderKind::FrontmostApp, self.frontmost_app.is_some()),
        ]
        .into_iter()
        .filter_map(|(k, on)| on.then_some(k))
        .collect()
    }

    /// Latest values seen from every provider (stale for stopped ones).
    pub fn snapshot(&self) -> SysState {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Formats `unix` seconds with an `NSDateFormatter` pattern in the current locale and time zone.
    pub fn format_time(unix: i64, pattern: &str) -> String {
        clock::format_time(unix, pattern)
    }

    pub fn audio_toggle_mute(&self) {
        audio::toggle_mute();
    }

    pub fn audio_step(&self, delta_percent: i32) {
        audio::step(delta_percent);
    }

    pub fn audio_set_percent(&self, percent: u32) {
        audio::set_percent(percent);
    }
}

impl Drop for ProviderManager {
    fn drop(&mut self) {
        self.set_active(HashSet::new());
    }
}

fn toggle<T>(slot: &mut Option<T>, want: bool, start: impl FnOnce() -> T) {
    match (slot.is_some(), want) {
        (false, true) => *slot = Some(start()),
        (true, false) => *slot = None,
        _ => {}
    }
}

fn apply_event(state: &mut SysState, event: &ProviderEvent) {
    match event {
        ProviderEvent::ClockSecond(c) | ProviderEvent::ClockMinute(c) => state.clock = *c,
        ProviderEvent::Battery {
            battery,
            low_power_mode,
        } => {
            state.battery = *battery;
            state.low_power_mode = *low_power_mode;
        }
        ProviderEvent::Audio(a) => state.audio = a.clone(),
        ProviderEvent::FrontmostApp(app) => state.frontmost_app = app.clone(),
    }
}
