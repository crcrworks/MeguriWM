use super::Tiling;
use super::floating::Restore;
use super::types::Workspace;
use crate::event::WindowId;
use crate::layout::{Dwindle, Shape};
use crate::session::{Choice, SavedWindow, Session};
use crate::workspace::hidden;
use crate::world::World;
use std::collections::BTreeMap;

/// What is left of the session taken up.
#[derive(Debug, Default)]
pub(super) struct Saved {
    /// Windows not seen yet.
    pub(super) windows: BTreeMap<WindowId, SavedWindow>,
    /// Trees still being rebuilt, until all their windows have come, a window their
    /// shape does not have joins, or the user changes them.
    pub(super) shapes: BTreeMap<Workspace, Shape>,
}

impl Tiling {
    /// Windows of the session taken up not seen yet stay in it while their app runs,
    /// and so do the shapes of the trees still being rebuilt.
    pub fn session(&self, world: &World) -> Session {
        let mut session = Session {
            shown: self.shown.iter().map(|(&m, &n)| (m, n)).collect(),
            special: self.special.iter().map(|(&m, &s)| (m, s)).collect(),
            remembered: self.remembered.iter().map(|(&m, &n)| (m, n)).collect(),
            homes: self.homes.iter().map(|(&ws, &m)| (ws, m)).collect(),
            returns: self.returns.iter().map(|(&ws, &m)| (ws, m)).collect(),
            ..Session::default()
        };
        // A tile carried by a move is saved in its tree as it was before.
        let lifted = self
            .drag
            .lifted
            .as_ref()
            .filter(|(id, _, _)| self.carried_tile() == Some(*id));
        let joined = self.placed.iter().chain(&self.floating).chain(&self.away);
        for (&id, &workspace) in joined {
            let Some(w) = world.window(id) else {
                continue;
            };
            let workspace = match lifted {
                Some(&(lifted, home, _)) if lifted == id => home,
                _ => workspace,
            };
            let choice = if self.floated.contains(&id) {
                Some(Choice::Floated)
            } else if self.tiled.contains(&id) {
                Some(Choice::Tiled)
            } else {
                None
            };
            session.windows.push(SavedWindow {
                id,
                pid: w.pid,
                workspace,
                choice,
                restore: self.floats.restore.get(&id).map(|r| r.frame),
                pinned: self.pinned.contains(&id),
                float: self.floats.sizes.get(&id).copied(),
            });
        }
        session.windows.extend(
            self.saved
                .windows
                .values()
                .filter(|w| world.app(w.pid).is_some() && world.window(w.id).is_none()),
        );
        let pending = |id: &WindowId| {
            self.saved
                .windows
                .get(id)
                .is_some_and(|w| world.app(w.pid).is_some())
        };
        session.recent = self
            .recent
            .iter()
            .filter(|(_, id)| world.window(**id).is_some() || pending(id))
            .map(|(&ws, &id)| (ws, id))
            .collect();
        let lifted = lifted.map(|(_, ws, shape)| (*ws, shape));
        for (ws, tree) in &self.trees {
            let shape = match lifted {
                Some((home, shape)) if home == *ws => Some(shape.clone()),
                _ => self
                    .saved
                    .shapes
                    .get(ws)
                    .cloned()
                    .or_else(|| tree.dwindle.shape()),
            };
            if let Some(shape) = shape {
                session.trees.push((*ws, shape));
            }
        }
        for (ws, shape) in self
            .saved
            .shapes
            .iter()
            .chain(lifted.as_ref().map(|(w, s)| (w, *s)))
        {
            if !self.trees.contains_key(ws) {
                session.trees.push((*ws, shape.clone()));
            }
        }
        session
    }

    /// Before the first update. A window rejoins only if its window number still
    /// belongs to the same process.
    pub fn resume(&mut self, session: Session) {
        self.shown.extend(session.shown);
        // As if they had windows at the last update: one whose windows are all gone
        // closes (`close_emptied`).
        self.filled.extend(
            session
                .special
                .iter()
                .map(|&(_, s)| (Workspace::special(s), None)),
        );
        self.special.extend(session.special);
        self.remembered.extend(session.remembered);
        self.homes.extend(session.homes);
        self.returns.extend(session.returns);
        self.recent.extend(session.recent);
        self.saved.windows = session.windows.into_iter().map(|w| (w.id, w)).collect();
        self.saved.shapes = session.trees.into_iter().collect();
    }

    pub(super) fn take_up_saved(&mut self, world: &World) {
        let seen: Vec<WindowId> = self
            .saved
            .windows
            .keys()
            .copied()
            .filter(|id| world.window(*id).is_some())
            .collect();
        for id in seen {
            let (Some(saved), Some(w)) = (self.saved.windows.remove(&id), world.window(id)) else {
                continue;
            };
            if saved.pid != w.pid
                || self.placed.contains_key(&id)
                || self.floating.contains_key(&id)
            {
                continue;
            }
            self.away.insert(id, saved.workspace);
            match saved.choice {
                Some(Choice::Floated) => {
                    self.floated.insert(id);
                }
                Some(Choice::Tiled) => {
                    self.tiled.insert(id);
                }
                None => {}
            }
            if saved.pinned {
                self.pinned.insert(id);
            }
            if let Some(size) = saved.float {
                self.floats.sizes.insert(id, size);
            }
            if let Some(frame) = saved.restore
                && hidden(w.frame, world.displays())
            {
                self.floats.restore.insert(
                    id,
                    Restore {
                        frame,
                        seen_parked: false,
                        given: false,
                    },
                );
            }
        }
    }

    pub(super) fn reshape(&mut self) {
        let (trees, placed) = (&mut self.trees, &self.placed);
        self.saved.shapes.retain(|ws, shape| {
            let Some(tree) = trees.get_mut(ws) else {
                return true;
            };
            if tree.dwindle.windows().iter().any(|&w| !shape.contains(w)) {
                return false;
            }
            let here = |w: WindowId| placed.get(&w) == Some(ws);
            tree.dwindle = Dwindle::from_shape(shape, here);
            !shape.windows().into_iter().all(here)
        });
    }

    pub(super) fn settle(&mut self, ws: Option<Workspace>) {
        if let Some(ws) = ws {
            self.saved.shapes.remove(&ws);
        }
    }
}
