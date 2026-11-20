//! Whether a key is swallowed is decided here, from the bindings and their flags alone:
//! the key tap calls this and never waits for a binding to run
//! (`docs/research/hyprland-lua-config.md` §6.1).

use super::keys::Trigger;
use meguri_core::{Command, Grab};
use meguri_sys::input::{KeyPress, Modifiers};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq)]
pub enum Dsp {
    Command(Command),
    /// `window.drag()` or `window.resize()` without arguments, on a mouse button.
    Drag(Grab),
    /// `""` is the default one.
    Submap(String),
    Exec(String),
    Exit,
    Reload,
    NoOp,
    Unsupported(&'static str),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Flags {
    pub repeating: bool,
    pub release: bool,
    pub non_consuming: bool,
    pub ignore_mods: bool,
    pub submap_universal: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Dsp(Dsp),
    /// The Lua function of this index in the config that made the keymap.
    Lua(usize),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Bind {
    /// The same in every keymap one load of the config makes, so a key held while
    /// bindings are added or removed at run time still finds its own. Ascending in a
    /// keymap.
    pub id: usize,
    /// `""` is the default one.
    pub submap: String,
    /// Where to go once it ran, if it did not change the submap itself.
    pub reset: Option<String>,
    pub mods: Modifiers,
    pub trigger: Trigger,
    pub flags: Flags,
    pub action: Action,
}

/// Several bindings of a key all run, in the order they were made.
#[derive(Debug, Default)]
pub struct Keymap {
    /// Which load of the config made it: Lua functions of an older one are gone.
    pub generation: u64,
    pub binds: Vec<Bind>,
}

impl Keymap {
    pub fn has_submap(&self, name: &str) -> bool {
        name.is_empty() || self.binds.iter().any(|b| b.submap == name)
    }
}

#[derive(Debug)]
struct Held {
    keycode: u16,
    swallowed: bool,
    generation: u64,
    /// Bindings that run again as it repeats, by [`Bind::id`].
    repeat: Vec<usize>,
    /// Bindings that run as it comes up, by [`Bind::id`].
    release: Vec<usize>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Decision {
    pub swallow: bool,
    /// Bindings to run, as indices in the keymap.
    pub fire: Vec<usize>,
}

#[derive(Debug, Default)]
pub struct Tap {
    pub keymap: Arc<Keymap>,
    pub submap: String,
    held: Vec<Held>,
}

pub enum Move {
    To(String),
    Missing(String),
}

impl Tap {
    #[cfg(test)]
    pub fn new(keymap: Arc<Keymap>) -> Self {
        Self {
            keymap,
            ..Self::default()
        }
    }

    /// Leaves a submap the new keymap does not have. Keys held still swallow their
    /// repeats and release, and run nothing more.
    pub fn replace(&mut self, keymap: Arc<Keymap>) {
        if !keymap.has_submap(&self.submap) {
            self.submap.clear();
        }
        self.keymap = keymap;
    }

    /// The bindings of a key held since a keymap of this generation, in the keymap
    /// now: none after a new load, and none that were removed or disabled since.
    fn current(&self, held: &Held, ids: &[usize]) -> Vec<usize> {
        if held.generation != self.keymap.generation {
            return Vec::new();
        }
        ids.iter()
            .filter_map(|id| self.keymap.binds.binary_search_by_key(id, |b| b.id).ok())
            .collect()
    }

    fn matches(&self, b: &Bind, keycode: u16, mods: Modifiers) -> bool {
        (b.submap == self.submap || b.flags.submap_universal)
            && b.trigger == Trigger::Key(keycode)
            && (b.flags.ignore_mods || b.mods == mods)
    }

    /// While `active` is off, a key going down matches nothing; one held from before
    /// still repeats and comes up as it went down.
    pub fn key(&mut self, press: KeyPress, active: bool) -> Decision {
        let at = self.held.iter().position(|h| h.keycode == press.keycode);
        if press.up {
            let Some(at) = at else {
                return Decision::default();
            };
            let held = self.held.swap_remove(at);
            return Decision {
                swallow: held.swallowed,
                fire: self.current(&held, &held.release),
            };
        }
        if press.repeat {
            return match at {
                Some(at) => {
                    let held = &self.held[at];
                    Decision {
                        swallow: held.swallowed,
                        fire: self.current(held, &held.repeat),
                    }
                }
                None => Decision::default(),
            };
        }
        // A key going down again was let go unseen.
        if let Some(at) = at {
            self.held.swap_remove(at);
        }
        if !active {
            return Decision::default();
        }
        let keymap = self.keymap.clone();
        let mut fired: Vec<usize> = (0..keymap.binds.len())
            .filter(|&i| self.matches(&keymap.binds[i], press.keycode, press.modifiers))
            .collect();
        if fired.is_empty() && !self.submap.is_empty() {
            fired = (0..keymap.binds.len())
                .filter(|&i| {
                    let b = &keymap.binds[i];
                    b.submap == self.submap
                        && b.trigger == Trigger::Catchall
                        && (b.flags.ignore_mods || b.mods == press.modifiers)
                })
                .collect();
        }
        if fired.is_empty() {
            return Decision::default();
        }
        let flags = |i: &usize| keymap.binds[*i].flags;
        let swallow = fired.iter().any(|i| !flags(i).non_consuming);
        let ids = |keep: fn(Flags) -> bool| {
            fired
                .iter()
                .filter(|i| keep(flags(i)))
                .map(|&i| keymap.binds[i].id)
                .collect()
        };
        let held = Held {
            keycode: press.keycode,
            swallowed: swallow,
            generation: keymap.generation,
            repeat: ids(|f| f.repeating),
            release: ids(|f| f.release),
        };
        fired.retain(|i| !flags(i).release);
        self.held.push(held);
        Decision {
            swallow,
            fire: fired,
        }
    }

    pub fn ran(&mut self, index: usize) -> Option<Move> {
        let bind = self.keymap.binds.get(index)?;
        let to = match (&bind.action, &bind.reset) {
            (Action::Dsp(Dsp::Submap(name)), _) => {
                if !self.keymap.has_submap(name) {
                    return Some(Move::Missing(name.clone()));
                }
                name.clone()
            }
            (_, Some(reset)) => reset.clone(),
            _ => return None,
        };
        self.submap.clone_from(&to);
        Some(Move::To(to))
    }

    pub fn set_submap(&mut self, name: &str) -> Result<(), String> {
        if !self.keymap.has_submap(name) {
            return Err(format!(
                "Cannot set submap {name}, submap doesn't exist (wasn't registered!)"
            ));
        }
        name.clone_into(&mut self.submap);
        Ok(())
    }

    pub fn grab(&self, button: u32, mods: Modifiers) -> Option<Grab> {
        self.keymap.binds.iter().find_map(|b| match b.action {
            Action::Dsp(Dsp::Drag(grab))
                if (b.submap == self.submap || b.flags.submap_universal)
                    && b.trigger == Trigger::Mouse(button)
                    && (b.flags.ignore_mods || b.mods == mods) =>
            {
                Some(grab)
            }
            _ => None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use meguri_core::Direction;

    const OPT: Modifiers = Modifiers::OPTION;
    const NONE: Modifiers = Modifiers(0);
    const H: u16 = 0x04;
    const ESC: u16 = 0x35;

    const PLAIN: Flags = Flags {
        repeating: false,
        release: false,
        non_consuming: false,
        ignore_mods: false,
        submap_universal: false,
    };

    fn flags(set: impl FnOnce(&mut Flags)) -> Flags {
        let mut flags = Flags::default();
        set(&mut flags);
        flags
    }

    fn bind_in(
        submap: &str,
        mods: Modifiers,
        trigger: Trigger,
        flags: Flags,
        action: Action,
    ) -> Bind {
        Bind {
            id: 0,
            submap: submap.into(),
            reset: None,
            mods,
            trigger,
            flags,
            action,
        }
    }

    fn bind(keycode: u16, flags: Flags) -> Bind {
        let focus = Action::Dsp(Dsp::Command(Command::Focus(Direction::Left)));
        bind_in("", OPT, Trigger::Key(keycode), flags, focus)
    }

    fn keymap(generation: u64, mut binds: Vec<Bind>) -> Keymap {
        for (i, b) in binds.iter_mut().enumerate() {
            b.id = i;
        }
        Keymap { generation, binds }
    }

    fn tap(binds: Vec<Bind>) -> Tap {
        Tap::new(Arc::new(keymap(1, binds)))
    }

    fn down(keycode: u16, modifiers: Modifiers) -> KeyPress {
        KeyPress {
            keycode,
            modifiers,
            repeat: false,
            up: false,
        }
    }

    fn repeat(keycode: u16) -> KeyPress {
        KeyPress {
            repeat: true,
            ..down(keycode, OPT)
        }
    }

    fn up(keycode: u16) -> KeyPress {
        KeyPress {
            up: true,
            ..down(keycode, OPT)
        }
    }

    fn decision(swallow: bool, fire: &[usize]) -> Decision {
        Decision {
            swallow,
            fire: fire.to_vec(),
        }
    }

    #[test]
    fn modifiers_match_exactly_unless_ignored_and_non_consuming_keys_go_through() {
        let mut esc = bind(ESC, flags(|f| f.ignore_mods = true));
        esc.mods = NONE;
        let mut t = tap(vec![
            bind(H, PLAIN),
            esc,
            bind(0x01, flags(|f| f.non_consuming = true)),
        ]);
        assert_eq!(t.key(down(H, OPT), true), decision(true, &[0]));
        assert_eq!(t.key(up(H), true), decision(true, &[]));
        assert_eq!(
            t.key(down(H, OPT.with(Modifiers::SHIFT)), true),
            decision(false, &[])
        );
        assert_eq!(t.key(down(H, NONE), true), decision(false, &[]));
        assert_eq!(
            t.key(down(ESC, Modifiers::COMMAND), true),
            decision(true, &[1])
        );
        assert_eq!(t.key(down(0x01, OPT), true), decision(false, &[2]));
        assert_eq!(t.key(up(0x01), true), decision(false, &[]));
    }

    #[test]
    fn nothing_matches_while_inactive_but_held_keys_finish() {
        let mut t = tap(vec![bind(H, flags(|f| f.release = true))]);
        assert_eq!(t.key(down(H, OPT), false), decision(false, &[]));
        assert_eq!(t.key(up(H), false), decision(false, &[]));
        assert_eq!(t.key(down(H, OPT), true), decision(true, &[]));
        assert_eq!(t.key(up(H), false), decision(true, &[0]));
    }

    #[test]
    fn repeats_run_repeating_bindings_and_releases_run_when_the_key_comes_up() {
        let mut t = tap(vec![
            bind(H, flags(|f| f.repeating = true)),
            bind(H, PLAIN),
            bind(ESC, PLAIN),
            bind(0x01, flags(|f| f.release = true)),
        ]);
        assert_eq!(t.key(down(H, OPT), true), decision(true, &[0, 1]));
        assert_eq!(t.key(repeat(H), true), decision(true, &[0]));
        assert_eq!(t.key(down(ESC, OPT), true), decision(true, &[2]));
        assert_eq!(t.key(repeat(ESC), true), decision(true, &[]));
        assert_eq!(t.key(repeat(0x02), true), decision(false, &[]));
        assert_eq!(t.key(down(0x01, OPT), true), decision(true, &[]));
        assert_eq!(t.key(repeat(0x01), true), decision(true, &[]));
        let bare = KeyPress {
            modifiers: NONE,
            ..up(0x01)
        };
        assert_eq!(t.key(bare, true), decision(true, &[3]));
        assert_eq!(t.key(up(0x01), true), decision(false, &[]));
    }

    #[test]
    fn submaps_hold_their_bindings_catchall_and_resets() {
        let submap = |name: &str| Action::Dsp(Dsp::Submap(name.into()));
        let mut resize = bind(H, PLAIN);
        resize.submap = "resize".into();
        resize.mods = NONE;
        resize.reset = Some(String::new());
        let mut t = tap(vec![
            bind_in("", OPT, Trigger::Key(0x0f), PLAIN, submap("resize")),
            resize,
            bind_in("resize", NONE, Trigger::Catchall, PLAIN, submap("")),
            bind_in(
                "",
                NONE,
                Trigger::Key(ESC),
                flags(|f| f.submap_universal = true),
                Action::Dsp(Dsp::NoOp),
            ),
            bind_in("", OPT, Trigger::Key(0x01), PLAIN, submap("none")),
        ]);
        assert_eq!(t.key(down(H, NONE), true), decision(false, &[]));
        assert_eq!(t.key(down(0x0f, OPT), true).fire, [0]);
        assert!(matches!(t.ran(0), Some(Move::To(s)) if s == "resize"));
        assert_eq!(t.key(down(ESC, NONE), true).fire, [3]);
        assert!(t.ran(3).is_none());
        assert_eq!(t.submap, "resize");
        assert_eq!(t.key(down(0x02, NONE), true).fire, [2]);
        assert_eq!(t.key(down(H, NONE), true).fire, [1]);
        assert!(matches!(t.ran(1), Some(Move::To(s)) if s.is_empty()));
        assert!(t.submap.is_empty());
        assert!(matches!(t.ran(4), Some(Move::Missing(s)) if s == "none"));
        assert!(t.set_submap("none").is_err());
        assert!(t.set_submap("resize").is_ok());
        t.replace(Arc::new(Keymap::default()));
        assert!(t.submap.is_empty());
    }

    #[test]
    fn keys_held_while_the_bindings_change_find_their_own_or_run_nothing_more() {
        let release = flags(|f| f.release = true);
        let binds = vec![
            bind(H, PLAIN),
            bind(ESC, PLAIN),
            bind(H, flags(|f| f.repeating = true)),
            bind(H, release),
        ];
        let mut t = tap(binds.clone());
        assert_eq!(t.key(down(H, OPT), true), decision(true, &[0, 2]));
        let mut fewer = keymap(1, binds);
        fewer.binds.remove(1);
        t.replace(Arc::new(fewer));
        assert_eq!(t.key(repeat(H), true), decision(true, &[1]));
        assert_eq!(t.key(up(H), true), decision(true, &[2]));

        let mut t = tap(vec![bind(H, PLAIN), bind(H, release)]);
        assert_eq!(t.key(down(H, OPT), true), decision(true, &[0]));
        t.replace(Arc::new(keymap(1, vec![bind(H, PLAIN)])));
        assert_eq!(t.key(up(H), true), decision(true, &[]));

        let mut t = tap(vec![bind(H, flags(|f| f.repeating = true))]);
        assert_eq!(t.key(down(H, OPT), true), decision(true, &[0]));
        t.replace(Arc::new(keymap(2, Vec::new())));
        assert_eq!(t.key(repeat(H), true), decision(true, &[]));
        assert_eq!(t.key(up(H), true), decision(true, &[]));
    }

    #[test]
    fn mouse_buttons_grab_in_the_current_submap() {
        let drag = |button, grab| {
            bind_in(
                "",
                OPT,
                Trigger::Mouse(button),
                PLAIN,
                Action::Dsp(Dsp::Drag(grab)),
            )
        };
        let t = tap(vec![drag(0, Grab::Move), drag(1, Grab::Resize)]);
        assert_eq!(t.grab(0, OPT), Some(Grab::Move));
        assert_eq!(t.grab(1, OPT), Some(Grab::Resize));
        assert_eq!(t.grab(0, NONE), None);
        assert_eq!(t.grab(2, OPT), None);
    }
}
