//! What MeguriWM draws over the windows besides their borders: Hyprland's dims
//! (`decoration.dim_special`, `decoration.dim_around`, [`dim`]), the bars of window
//! groups ([`groupbar`]) and the notifications of `hl.notification.create` ([`hud`]).
//! The core says what to show after each batch, the config thread changes the
//! notifications; the main thread shows them all ([`host`]).

pub mod dim;
pub mod groupbar;
mod host;
pub mod hud;

pub use dim::{Dim, Scene};
pub use groupbar::GroupBarHitMap;
pub use hud::Hud;

use objc2::MainThreadMarker;
use std::sync::{Arc, Mutex};

/// Sends to the main thread from any thread. Scenes sent faster than it shows them
/// are shown as the last one.
#[derive(Clone)]
pub struct Decorations {
    latest: Arc<Mutex<Option<(Scene, bool)>>>,
}

impl Decorations {
    /// Draws `hud` from now on, and the scenes [`Decorations::show`] is given once
    /// the main thread runs its run loop.
    pub fn start(mtm: MainThreadMarker, hud: Arc<Hud>) -> Self {
        host::install(mtm, hud.clone());
        hud.set_waker(Box::new(|| host::on_main(|h| h.draw_notes())));
        host::on_main(|h| h.draw_notes());
        Self {
            latest: Arc::new(Mutex::new(None)),
        }
    }

    /// `restacked`: windows were ordered since the last scene, so the dims and bars
    /// are ordered again where they go.
    pub fn show(&self, scene: Scene, restacked: bool) {
        let mut latest = self.latest.lock().unwrap_or_else(|e| e.into_inner());
        let idle = latest.is_none();
        let restacked = restacked || latest.as_ref().is_some_and(|(_, r)| *r);
        *latest = Some((scene, restacked));
        drop(latest);
        if idle {
            let latest = self.latest.clone();
            host::on_main(move |h| {
                let taken = latest.lock().unwrap_or_else(|e| e.into_inner()).take();
                if let Some((scene, restacked)) = taken {
                    h.apply(scene, restacked);
                }
            });
        }
    }
}
