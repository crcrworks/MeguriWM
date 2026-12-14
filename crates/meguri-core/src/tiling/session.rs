use super::Tiling;
use super::floating::Restore;
use super::layouts::WorkspaceLayout;
use super::types::{Toggle, Workspace};
use crate::event::WindowId;
use crate::group::{Group, GroupId};
use crate::layout::Dwindle;
use crate::scrolling::{CameraState, Scrolling};
use crate::session::{Choice, SavedGroup, SavedLayout, SavedWindow, Session};
use crate::workspace::hidden;
use crate::world::World;
use std::collections::{BTreeMap, BTreeSet};

/// What is left of the session taken up.
#[derive(Debug, Default)]
pub(super) struct Saved {
    /// Windows not seen yet.
    pub(super) windows: BTreeMap<WindowId, SavedWindow>,
    /// Trees and tapes still being rebuilt, until all their windows have come, a
    /// window their layout does not have joins, or the user changes them.
    pub(super) layouts: BTreeMap<Workspace, SavedLayout>,
    /// The windows of each of `layouts` there when it was last taken up: it is
    /// taken up again only as more of them come.
    pub(super) restored: BTreeMap<Workspace, BTreeSet<WindowId>>,
    /// The camera of each tape of `restored` as last taken up: one that differs
    /// before more windows come was changed since, and is kept as it is then.
    pub(super) shaped: BTreeMap<Workspace, CameraState>,
    /// Groups of the session whose members have not all come back yet.
    pub(super) groups: Vec<PendingGroup>,
}

/// A group of the session taken up, made again of its members as each comes back
/// as the same window of the same process, in their saved order.
#[derive(Debug)]
pub(super) struct PendingGroup {
    /// In the order of the tabs, those back and those still to come.
    members: Vec<WindowId>,
    /// The member that showed: it shows again as it comes back, unless another
    /// was chosen meanwhile.
    current: WindowId,
    locked: bool,
    denied: bool,
    /// The group made of the members back so far, and its member showing as the
    /// session left it.
    live: Option<(GroupId, WindowId)>,
}

impl PendingGroup {
    fn of(g: SavedGroup) -> Option<Self> {
        Some(Self {
            current: *g.members.get(g.current)?,
            members: g.members,
            locked: g.locked,
            denied: g.denied,
            live: None,
        })
    }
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
            groups: self.saved_groups(world),
            lock_groups: self.groups.global_lock(),
            ..Session::default()
        };
        // A tile carried by a move is saved in its tree or tape as it was before.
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
                denied: self.groups.is_window_denied(id),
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
        let lifted = lifted.map(|(_, ws, layout)| (*ws, layout));
        for (ws, tree) in &self.trees {
            let layout = match lifted {
                Some((home, layout)) if home == *ws => Some(layout.clone()),
                _ => self.saved.layouts.get(ws).cloned().or_else(|| tree.save()),
            };
            if let Some(layout) = layout {
                session.layouts.push((*ws, layout));
            }
        }
        for (ws, layout) in self
            .saved
            .layouts
            .iter()
            .chain(lifted.as_ref().map(|(w, s)| (w, *s)))
        {
            if !self.trees.contains_key(ws) && !session.layouts.iter().any(|(w, _)| w == ws) {
                session.layouts.push((*ws, layout.clone()));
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
        let lock = if session.lock_groups {
            Toggle::On
        } else {
            Toggle::Off
        };
        self.groups.set_global_lock(lock);
        self.saved.groups = session
            .groups
            .into_iter()
            .filter_map(PendingGroup::of)
            .collect();
        self.saved.windows = session.windows.into_iter().map(|w| (w.id, w)).collect();
        self.saved.layouts = session.layouts.into_iter().collect();
    }

    /// Windows of the session seen: what they had, theirs again only when they
    /// belong to the same process still, their groups among it.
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
            if saved.denied {
                self.groups.set_window_denied(id, Toggle::On);
            }
            self.rejoin(id);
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
        self.forget_pending(world);
    }

    /// `id`, back, into the group of the session it was in: a group of its own as
    /// the first member back, else in its saved place among those back. The
    /// member that showed shows again, in the place of the one standing for it,
    /// unless another was chosen since.
    fn rejoin(&mut self, id: WindowId) {
        let Some(p) = self
            .saved
            .groups
            .iter_mut()
            .find(|p| p.members.contains(&id))
        else {
            return;
        };
        let Some((gid, shown)) = p.live else {
            p.live = self
                .groups
                .restore_group(vec![id], 0, p.locked, p.denied)
                .map(|gid| (gid, id));
            // It stands for the member that showed in a layout being rebuilt.
            if id != p.current {
                for layout in self.saved.layouts.values_mut() {
                    layout.replace(p.current, id);
                }
            }
            return;
        };
        let Some(g) = self.groups.group(gid) else {
            return;
        };
        let rank = |m: WindowId| p.members.iter().position(|&x| x == m);
        let at = g.members().iter().filter(|&&m| rank(m) < rank(id)).count();
        let untouched = g.current() == shown;
        if !self.groups.restore_member(gid, id, at) || id != p.current || !untouched {
            return;
        }
        self.groups.activate(id);
        p.live = Some((gid, id));
        for layout in self.saved.layouts.values_mut() {
            layout.replace(shown, id);
        }
    }

    /// What is left to come of the groups of the session: members whose window is
    /// no longer awaited (gone with their app, or another process's now) are
    /// forgotten, and so are groups taken apart since, or with nothing to come.
    fn forget_pending(&mut self, world: &World) {
        let (groups, windows) = (&self.groups, &self.saved.windows);
        let awaited = |m: &WindowId| windows.get(m).is_some_and(|w| world.app(w.pid).is_some());
        self.saved.groups.retain_mut(|p| {
            let live = p.live.map(|(gid, _)| gid);
            if live.is_some_and(|gid| groups.group(gid).is_none()) {
                return false;
            }
            p.members.retain(|m| {
                awaited(m) || (live.is_some() && groups.group_of(*m).map(Group::id) == live)
            });
            p.members.iter().any(awaited)
        });
    }

    /// The groups, with the members of those of the session still to come in their
    /// places, for them to come back as they would have.
    fn saved_groups(&self, world: &World) -> Vec<SavedGroup> {
        let awaited = |m: WindowId| {
            world.window(m).is_none()
                && self
                    .saved
                    .windows
                    .get(&m)
                    .is_some_and(|w| world.app(w.pid).is_some())
        };
        let pending = |gid: GroupId| {
            self.saved
                .groups
                .iter()
                .find(|p| p.live.is_some_and(|(g, _)| g == gid))
        };
        let mut out: Vec<SavedGroup> = self
            .groups
            .groups()
            .map(|g| {
                let mut members = g.members().to_vec();
                let mut current = g.current();
                if let Some(p) = pending(g.id()) {
                    let rank = |m: WindowId| p.members.iter().position(|&x| x == m);
                    for &m in p.members.iter().filter(|&&m| awaited(m)) {
                        let at = members.iter().filter(|&&x| rank(x) < rank(m)).count();
                        members.insert(at, m);
                    }
                    if p.live.is_some_and(|(_, shown)| shown == current) && awaited(p.current) {
                        current = p.current;
                    }
                }
                SavedGroup {
                    current: members.iter().position(|&m| m == current).unwrap_or(0),
                    locked: g.is_locked(),
                    denied: g.is_denied(),
                    members,
                }
            })
            .collect();
        out.extend(
            self.saved
                .groups
                .iter()
                .filter(|p| p.live.is_none())
                .filter_map(|p| {
                    let members: Vec<WindowId> =
                        p.members.iter().copied().filter(|&m| awaited(m)).collect();
                    let current = members.iter().position(|&m| m == p.current);
                    (!members.is_empty()).then(|| SavedGroup {
                        current: current.unwrap_or(0),
                        locked: p.locked,
                        denied: p.denied,
                        members,
                    })
                }),
        );
        out
    }

    /// The tapes being rebuilt as they are before windows arrive at an update.
    pub(super) fn tapes_before(&self) -> BTreeMap<Workspace, Scrolling> {
        self.saved
            .restored
            .keys()
            .filter_map(|ws| {
                let s = self.trees.get(ws)?.scrolling()?;
                Some((*ws, s.clone()))
            })
            .collect()
    }

    /// A saved tape is taken up as saved, then its active column brought into view
    /// at the next layout, the display it is on being maybe of another width now.
    /// Taken up again as more of its windows come: the camera, the active window and
    /// what the user changed since (`before`, the tape before they came) stay.
    pub(super) fn reshape(&mut self, before: &BTreeMap<Workspace, Scrolling>) {
        let (trees, placed, refit) = (&mut self.trees, &self.placed, &mut self.refit);
        let restored = &mut self.saved.restored;
        let shaped = &mut self.saved.shaped;
        let layouts = &mut self.saved.layouts;
        restored.retain(|ws, _| layouts.contains_key(ws));
        shaped.retain(|ws, _| restored.contains_key(ws));
        layouts.retain(|ws, layout| {
            let Some(tree) = trees.get_mut(ws) else {
                return true;
            };
            if tree.windows().iter().any(|&w| !layout.contains(w)) {
                restored.remove(ws);
                return false;
            }
            let here = |w: WindowId| placed.get(&w) == Some(ws);
            let present: BTreeSet<WindowId> =
                layout.windows().into_iter().filter(|&w| here(w)).collect();
            let pending = present.len() < layout.windows().len();
            let last = restored.get(ws);
            if last.is_some_and(|l| present.is_subset(l)) {
                return pending;
            }
            let again = last.is_some();
            *tree = match (layout, &*tree) {
                (SavedLayout::Dwindle(shape), _) => {
                    WorkspaceLayout::Dwindle(Dwindle::from_shape(shape, here))
                }
                (SavedLayout::Scrolling(tape), live) => {
                    let mut s = Scrolling::restore(tape, here);
                    if let Some(live) = live.scrolling() {
                        let camera = before
                            .get(ws)
                            .filter(|b| again && shaped.get(ws) != Some(&b.camera_state()));
                        s.adopt(live, camera);
                    }
                    if !again {
                        refit.insert(*ws);
                    }
                    WorkspaceLayout::Scrolling(s)
                }
            };
            if pending {
                restored.insert(*ws, present);
                if let Some(s) = tree.scrolling() {
                    shaped.insert(*ws, s.camera_state());
                }
            } else {
                restored.remove(ws);
                shaped.remove(ws);
            }
            pending
        });
    }

    pub(super) fn settle(&mut self, ws: Option<Workspace>) {
        if let Some(ws) = ws {
            self.saved.layouts.remove(&ws);
            self.saved.restored.remove(&ws);
            self.saved.shaped.remove(&ws);
        }
    }
}
