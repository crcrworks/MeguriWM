//! What the core learns of the apps (AX observers) and of WindowServer (listings,
//! queries, notifications), and the displays it holds back while they settle.

use super::{
    Batch, Core,
    inbox::{Action, Call, Inbox, Outcome},
};
use crate::observe::app::AppHandle;
use meguri_core::{
    Change, Event, Manage, Observation, Pid, Reads, Rect, ServerNotice, ServerWindow, WindowId,
    WindowTags, World,
};
use meguri_sys::{
    display,
    skylight::{
        self, ATTRIBUTE_ON_SCREEN, MAX_NOTIFICATION_WINDOWS, QUERY_TITLES, Query, WindowRecord,
    },
};
use std::{
    fmt,
    sync::Arc,
    time::{Duration, Instant},
};

/// Delay before retrying a WindowServer call that failed: one frame at 144 Hz,
/// doubling per consecutive failure up to [`RETRY_MAX`]. Every batch honours it, so
/// a stream of events cannot turn a failing call into one attempt per event.
const RETRY_BASE: Duration = Duration::from_millis(7);
const RETRY_MAX: Duration = Duration::from_secs(1);

/// How long the set of displays has to stay the same before a change of it is
/// taken in. Unplugging a display, macOS shows a stand-in display for about 1.6
/// seconds, almost 2 seconds after.
const SETTLE: Duration = Duration::from_secs(3);

#[derive(Debug, Default)]
pub(super) struct Backoff {
    failures: u32,
    until: Option<Instant>,
}

impl Backoff {
    pub(super) fn ready(&self, now: Instant) -> bool {
        self.until.is_none_or(|until| now >= until)
    }

    pub(super) fn wait(&self, now: Instant) -> Duration {
        self.until
            .map_or(RETRY_BASE, |until| until.saturating_duration_since(now))
    }

    fn fail(&mut self, now: Instant, what: fmt::Arguments<'_>) {
        if self.failures == 0 {
            eprintln!("meguriwm: {what}; retrying");
        }
        self.failures = self.failures.saturating_add(1);
        let delay = RETRY_BASE.saturating_mul(1 << (self.failures - 1).min(8));
        self.until = Some(now + delay.min(RETRY_MAX));
    }

    fn succeed(&mut self, what: &str) {
        if self.failures > 0 {
            eprintln!(
                "meguriwm: {what} recovered after {} failed attempts",
                self.failures
            );
        }
        *self = Self::default();
    }
}

#[derive(Debug, Default)]
pub(super) struct Subscription {
    pub(super) failed: bool,
    pub(super) backoff: Backoff,
    limit_warned: bool,
}

/// Display lists held back while the set of displays (their UUIDs) changes, so
/// workspaces never go to a display only there for a moment.
#[derive(Default)]
pub(super) struct Settling {
    /// The displays are `None` while none came since the change began.
    held: Option<(Instant, Option<Vec<meguri_core::Display>>)>,
    /// Whether the first displays have gone in. Not whether any are there: after
    /// every display went away, the next ones wait as any change does.
    seen: bool,
}

impl Settling {
    pub(super) fn holding(&self) -> bool {
        self.held.is_some()
    }

    fn begin(&mut self, now: Instant) -> bool {
        let fresh = self.held.is_none();
        let displays = self.held.take().and_then(|(_, d)| d);
        self.held = Some((now + SETTLE, displays));
        fresh
    }

    /// Returns the displays if they go in at once.
    fn offer(
        &mut self,
        now: Instant,
        current: &[meguri_core::Display],
        displays: Vec<meguri_core::Display>,
    ) -> Option<Vec<meguri_core::Display>> {
        let set = |ds: &[meguri_core::Display]| {
            let mut set: Vec<_> = ds.iter().map(|d| d.monitor).collect();
            set.sort_unstable();
            set
        };
        let now_set = set(&displays);
        if !self.seen || (self.held.is_none() && set(current) == now_set) {
            self.seen = true;
            self.held = None;
            return Some(displays);
        }
        let due = match &self.held {
            Some((due, held)) if set(held.as_deref().unwrap_or(current)) == now_set => *due,
            _ => now + SETTLE,
        };
        self.held = Some((due, Some(displays)));
        None
    }

    /// `Some` with the ones held, if any came.
    fn due(&mut self, now: Instant) -> Option<Option<Vec<meguri_core::Display>>> {
        if self.held.as_ref().is_some_and(|(due, _)| *due <= now) {
            return self.held.take().map(|(_, d)| d);
        }
        None
    }

    pub(super) fn deadline(&self) -> Option<Instant> {
        self.held.as_ref().map(|(due, _)| *due)
    }
}

/// After a click or a Command shortcut, when to read the visible windows again for
/// one that began to minimize: WindowServer reports it only once the animation
/// ends, but tags it at once. Three looks cover clicks, idle apps, and busy main threads.
const MINIMIZE_CHECKS: [Duration; 3] = [
    Duration::from_millis(20),
    Duration::from_millis(60),
    Duration::from_millis(130),
];

#[derive(Default)]
pub(super) struct MinimizeProbe {
    checks: [Option<Instant>; 3],
}

impl MinimizeProbe {
    pub(super) fn arm(&mut self, now: Instant) {
        self.checks = MINIMIZE_CHECKS.map(|after| Some(now + after));
    }

    pub(super) fn take_due(&mut self, now: Instant) -> bool {
        let mut fired = false;
        for check in &mut self.checks {
            if check.is_some_and(|at| at <= now) {
                *check = None;
                fired = true;
            }
        }
        fired
    }

    pub(super) fn deadline(&self) -> Option<Instant> {
        self.checks.iter().flatten().min().copied()
    }
}

impl Core {
    pub(super) fn take_event(
        &mut self,
        event: Event,
        inbox: &Arc<Inbox>,
        now: Instant,
        batch: &mut Batch,
    ) {
        self.route(&event, inbox);
        // A window raised, shown again or moved to another Space needs its border put
        // back above it; the world only re-reads it.
        if let Event::Server {
            notice: ServerNotice::Reordered | ServerNotice::OrderedIn | ServerNotice::AddedToSpace,
            id,
        } = event
        {
            batch.restack.push(id);
        }
        let Event::DisplaysChanged(displays) = event else {
            batch.changes.extend(self.world.apply(event));
            return;
        };
        let held = self.settling.holding();
        match self.settling.offer(now, self.world.displays(), displays) {
            Some(displays) => {
                batch
                    .changes
                    .extend(self.world.apply(Event::DisplaysChanged(displays)));
                // The first displays end a change begun before them: nothing waits
                // for its deadline any more.
                if held {
                    batch.actions.push(Action::DisplaysSettled);
                    if let Some(tiler) = &mut self.tiler {
                        tiler.tiling.set_displays_settled(true);
                        tiler.lay_out_again();
                    }
                }
            }
            None if !held => {
                batch.actions.push(Action::DisplaysSettling);
                if let Some(tiler) = &mut self.tiler {
                    tiler.tiling.set_displays_settled(false);
                    tiler.abandon_swipe();
                }
            }
            None => {}
        }
    }

    pub(super) fn displays_changing(&mut self, now: Instant, actions: &mut Vec<Action>) {
        if self.settling.begin(now) {
            actions.push(Action::DisplaysSettling);
            if let Some(tiler) = &mut self.tiler {
                tiler.tiling.set_displays_settled(false);
                tiler.abandon_swipe();
            }
        }
    }

    /// Takes in the displays held once they settled; what macOS moved meanwhile is
    /// laid out again.
    pub(super) fn settle_displays(&mut self, now: Instant, batch: &mut Batch) {
        if let Some(displays) = self.settling.due(now) {
            if let Some(displays) = displays {
                batch
                    .changes
                    .extend(self.world.apply(Event::DisplaysChanged(displays)));
            }
            batch.actions.push(Action::DisplaysSettled);
            if let Some(tiler) = &mut self.tiler {
                // The tapes take the new widths once, now that they are final.
                tiler.tiling.set_displays_settled(true);
                tiler.lay_out_again();
            }
        }
        if let Some(tiler) = &mut self.tiler {
            tiler.displays_seen(self.world.displays().len());
        }
    }

    /// Lists and reads what the world asks for: the listing, then the queries.
    /// Subscribes before reading, so that a change right after the read of a tracked
    /// window still notifies.
    pub(super) fn read_windows(
        &mut self,
        now: Instant,
        changes: &mut Vec<Change>,
    ) -> (Option<Call>, Option<Call>) {
        let listing = self.list(now, changes);
        let reads = if self.query.ready(now) {
            self.world.take_reads()
        } else {
            Reads::default()
        };
        self.subscribe(now);
        let mark = changes.len();
        let mut query = self.read_server(reads, now, changes);
        self.subscribe(now);
        // Windows the read added were not subscribed yet: read them once more. This
        // costs a query only when windows appear; subscribing to every candidate first
        // would cost a request for each menu or tooltip.
        let added: Vec<WindowId> = changes[mark..]
            .iter()
            .filter_map(|c| match c {
                Change::WindowAdded(id) => Some(*id),
                _ => None,
            })
            .collect();
        if !added.is_empty() && self.query.ready(now) {
            let again = Reads {
                ids: added,
                titles: false,
            };
            let second = self.read_server(again, now, changes);
            query = query.map(|q| q.and(second)).or(second);
        }
        (listing, query)
    }

    fn route(&mut self, event: &Event, inbox: &Arc<Inbox>) {
        match event {
            Event::AppLaunched { app, .. } => {
                // The startup listing and the launch notification can both report
                // an app; the world merges them and only the first starts observing.
                if self.world.app(app.pid).is_none() {
                    self.observe(app.pid, inbox);
                }
            }
            Event::AppActivated(pid) => {
                // An app that could not be observed (hung, or AX not up in time)
                // gets another attempt when the user switches to it.
                let failed = matches!(
                    self.world.app(*pid).map(|a| &a.observation),
                    Some(Observation::Failed(_))
                );
                if failed && !self.apps.contains_key(pid) {
                    self.observe(*pid, inbox);
                } else if let Some(handle) = self.apps.get(pid) {
                    // Until it answers, the app's focused window is the one it had
                    // when last in front ([`World::focus_confirmed`]).
                    handle.read_focus();
                }
            }
            // The observer thread exits after reporting a failure.
            Event::AppObservationFailed { pid, .. } => {
                self.apps.remove(pid);
            }
            Event::AppTerminated(pid) => {
                if let Some(handle) = self.apps.remove(pid) {
                    handle.stop();
                }
            }
            // AX only lists windows on the active Spaces; attach title observers to
            // the ones that just became visible.
            Event::ActiveSpaceChanged => {
                for handle in self.apps.values() {
                    handle.rescan();
                }
            }
            _ => {}
        }
    }

    fn observe(&mut self, pid: Pid, inbox: &Arc<Inbox>) {
        self.next_generation += 1;
        match AppHandle::spawn(pid, self.next_generation, inbox.clone()) {
            Ok(handle) => {
                if let Some(old) = self.apps.insert(pid, handle) {
                    old.stop();
                }
            }
            Err(e) => inbox.event(Event::AppObservationFailed {
                pid,
                reason: format!("spawn observer thread: {e}"),
            }),
        }
    }

    fn subscribe(&mut self, now: Instant) {
        let tracked = self.world.take_subscription();
        let sub = &self.subscription;
        let retry = sub.failed && sub.backoff.ready(now);
        let Some(mut ids) =
            tracked.or_else(|| retry.then(|| self.world.windows().map(|w| w.id).collect()))
        else {
            return;
        };
        if ids.len() > MAX_NOTIFICATION_WINDOWS {
            // Keep the windows layouts act on; the rest only lose notifications.
            ids.sort_by_key(|&id| {
                !matches!(self.world.manage(id), Some(Manage::Tile | Manage::Float(_)))
            });
            if !self.subscription.limit_warned {
                self.subscription.limit_warned = true;
                eprintln!(
                    "meguriwm: {} windows exceed the {MAX_NOTIFICATION_WINDOWS}-window \
                     notification limit; unmanaged windows beyond it get no notifications",
                    ids.len()
                );
            }
            ids.truncate(MAX_NOTIFICATION_WINDOWS);
        }
        let ids: Vec<u32> = ids.iter().map(|id| id.0).collect();
        let sub = &mut self.subscription;
        let e = skylight::request_window_notifications(self.cid, &ids);
        sub.failed = e != 0;
        if e == 0 {
            sub.backoff.succeed("SLSRequestNotificationsForWindows");
        } else {
            sub.backoff.fail(
                now,
                format_args!(
                    "SLSRequestNotificationsForWindows ({} windows) returned {e}",
                    ids.len()
                ),
            );
        }
    }

    fn list(&mut self, now: Instant, changes: &mut Vec<Change>) -> Option<Call> {
        if !self.world.wants_listing() || !self.listing.ready(now) {
            return None;
        }
        self.world.take_listing();
        let begin = Instant::now();
        // Read here rather than taken from the world's displays, so a retry also
        // retries reading a Space that could not be read.
        let displays = display::active_displays(self.cid);
        let mut spaces: Vec<u64> = displays.iter().filter_map(|d| d.current_space).collect();
        spaces.sort_unstable();
        spaces.dedup();
        let unread = displays
            .iter()
            .filter(|d| d.current_space.is_none())
            .count();
        // Without any Space the listing would be empty and still complete the sync.
        let result = if unread > 0 && spaces.is_empty() {
            None
        } else {
            skylight::list_windows(self.cid, &spaces)
        };
        let took = begin.elapsed();
        let Some(ids) = result else {
            self.world.request_listing();
            self.listing.fail(
                now,
                format_args!(
                    "listing the windows on the current Spaces failed ({} displays, \
                     {unread} without a readable current Space)",
                    displays.len()
                ),
            );
            return Some(Call {
                windows: 0,
                took,
                outcome: Outcome::Failed,
            });
        };
        self.listing
            .succeed("listing the windows on the current Spaces");
        if unread > 0 && !self.spaces_warned {
            self.spaces_warned = true;
            eprintln!(
                "meguriwm: {unread} of {} displays have no readable current Space; their \
                 windows are found only when they join a Space",
                displays.len()
            );
        }
        let windows = ids.len();
        changes.extend(self.world.apply(Event::WindowsListed(
            ids.into_iter().map(WindowId).collect(),
        )));
        Some(Call {
            windows,
            took,
            outcome: Outcome::Ok,
        })
    }

    fn read_server(
        &mut self,
        reads: Reads,
        now: Instant,
        changes: &mut Vec<Change>,
    ) -> Option<Call> {
        if reads.ids.is_empty() {
            return None;
        }
        let ids: Vec<u32> = reads.ids.iter().map(|id| id.0).collect();
        let flags = if reads.titles { QUERY_TITLES } else { 0 };
        let begin = Instant::now();
        let result = skylight::query_windows(self.cid, &ids, flags);
        let took = begin.elapsed();
        let outcome = match &result {
            Some(q) if q.complete => {
                self.query.succeed("SLSWindowQueryWindows");
                Outcome::Ok
            }
            Some(q) => {
                self.query.fail(
                    now,
                    format_args!(
                        "SLSWindowQueryWindows returned fewer windows than it counted \
                         ({} for {} ids)",
                        q.records.len(),
                        ids.len()
                    ),
                );
                Outcome::Incomplete
            }
            None => {
                self.query.fail(
                    now,
                    format_args!("SLSWindowQueryWindows failed for {} windows", ids.len()),
                );
                Outcome::Failed
            }
        };
        apply_read(&mut self.world, reads, result, changes);
        Some(Call {
            windows: ids.len(),
            took,
            outcome,
        })
    }
}

/// Applies one batched read. Only a complete read reports windows as missing: after
/// a failed read (`None`) every id goes back for a retry, and after an incomplete one
/// the records apply and the ids it left out go back.
fn apply_read(world: &mut World, reads: Reads, result: Option<Query>, changes: &mut Vec<Change>) {
    let Some(Query { records, complete }) = result else {
        world.retry_reads(reads);
        return;
    };
    let Reads { ids, titles } = reads;
    let mut found: Vec<u32> = records.iter().map(|r| r.id).collect();
    found.sort_unstable();
    let missing: Vec<WindowId> = ids
        .into_iter()
        .filter(|id| found.binary_search(&id.0).is_err())
        .collect();
    changes.extend(world.apply(Event::ServerWindows {
        windows: records.into_iter().map(server_window).collect(),
        titles,
    }));
    if missing.is_empty() {
        return;
    }
    if complete {
        changes.extend(world.apply(Event::ServerWindowsMissing(missing)));
    } else {
        world.retry_reads(Reads {
            ids: missing,
            titles,
        });
    }
}

fn server_window(r: WindowRecord) -> ServerWindow {
    ServerWindow {
        id: WindowId(r.id),
        pid: Pid(r.pid),
        bounds: Rect::new(
            r.bounds.origin.x,
            r.bounds.origin.y,
            r.bounds.size.width,
            r.bounds.size.height,
        ),
        level: r.level,
        alpha: r.alpha,
        parent: (r.parent != 0).then_some(WindowId(r.parent)),
        tags: WindowTags(r.tags),
        on_screen: r.attributes & ATTRIBUTE_ON_SCREEN != 0,
        title: r.title,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use meguri_core::{ActivationPolicy, AppInfo};
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};

    const STANDARD: u64 = WindowTags::DOCUMENT | WindowTags::TILE_CAPABLE;

    fn record(id: u32) -> WindowRecord {
        WindowRecord {
            id,
            pid: 1,
            bounds: CGRect::new(CGPoint::new(10.0, 40.0), CGSize::new(300.0, 200.0)),
            level: 0,
            alpha: 1.0,
            parent: 0,
            tags: STANDARD,
            attributes: ATTRIBUTE_ON_SCREEN | 1,
            title: None,
        }
    }

    fn moved(id: u32) -> WindowRecord {
        WindowRecord {
            bounds: CGRect::new(CGPoint::new(60.0, 40.0), CGSize::new(300.0, 200.0)),
            ..record(id)
        }
    }

    fn query(records: Vec<WindowRecord>, complete: bool) -> Option<Query> {
        Some(Query { records, complete })
    }

    fn reads(ids: &[u32], titles: bool) -> Reads {
        Reads {
            ids: ids.iter().copied().map(WindowId).collect(),
            titles,
        }
    }

    fn world_with_windows(ids: &[u32]) -> World {
        let mut w = World::new();
        w.apply(Event::AppLaunched {
            app: AppInfo {
                pid: Pid(1),
                bundle_id: None,
                name: "App".into(),
                policy: ActivationPolicy::Regular,
                hidden: false,
            },
            initial: false,
        });
        w.apply(Event::WindowsListed(
            ids.iter().copied().map(WindowId).collect(),
        ));
        let reads = w.take_reads();
        let records = ids.iter().copied().map(record).collect();
        apply_read(&mut w, reads, query(records, true), &mut Vec::new());
        assert_eq!(w.windows().count(), ids.len());
        w
    }

    #[test]
    fn records_map_tags_attributes_and_titles() {
        let s = server_window(WindowRecord {
            parent: 7,
            attributes: 1,
            title: Some("t".into()),
            ..record(10)
        });
        assert_eq!(s.tags, WindowTags(STANDARD));
        assert!(!s.on_screen);
        assert_eq!(s.parent, Some(WindowId(7)));
        assert_eq!(s.title.as_deref(), Some("t"));
        assert!(server_window(record(10)).on_screen);
    }

    /// A failed read gives every id back; an incomplete one applies its records and
    /// gives back only the ids it left out, without counting them as missing.
    #[test]
    fn a_read_that_is_not_complete_is_retried_without_a_strike() {
        let mut w = world_with_windows(&[10, 11]);
        w.apply(Event::WindowsListed(vec![WindowId(12)]));
        w.take_reads();
        let mut changes = Vec::new();
        apply_read(&mut w, reads(&[10, 11, 12], true), None, &mut changes);
        assert!(changes.is_empty());
        assert_eq!(w.windows().count(), 2);
        let retry = w.take_reads();
        assert_eq!(retry.ids, [WindowId(10), WindowId(11), WindowId(12)]);
        assert!(retry.titles);

        apply_read(&mut w, retry, query(vec![moved(11)], false), &mut changes);
        assert_eq!(changes, [Change::WindowFrame(WindowId(11))]);
        assert_eq!(w.take_reads().ids, [WindowId(10), WindowId(12)]);
        assert!(w.window(WindowId(10)).is_some());
        // Missed by a complete read now, it takes its first strike only.
        changes.clear();
        apply_read(
            &mut w,
            reads(&[10], false),
            query(vec![], true),
            &mut changes,
        );
        assert!(changes.is_empty(), "{changes:?}");
        assert!(w.window(WindowId(10)).is_some());
    }

    /// A window a complete read leaves out is read again, and goes only once a
    /// second read leaves it out too.
    #[test]
    fn a_complete_read_removes_a_window_it_misses_twice() {
        let mut w = world_with_windows(&[10, 11]);
        let mut changes = Vec::new();
        apply_read(
            &mut w,
            reads(&[10, 11], false),
            query(vec![moved(11)], true),
            &mut changes,
        );
        assert_eq!(changes, [Change::WindowFrame(WindowId(11))]);
        assert_eq!(
            w.window(WindowId(11)).unwrap().frame,
            Rect::new(60.0, 40.0, 300.0, 200.0)
        );
        let again = w.take_reads();
        assert_eq!(again.ids, [WindowId(10)], "re-read scheduled");
        changes.clear();
        apply_read(&mut w, again, query(vec![], true), &mut changes);
        assert_eq!(
            changes,
            [Change::WindowRemoved {
                id: WindowId(10),
                pid: Pid(1)
            }]
        );
    }

    #[test]
    fn backoff_doubles_from_one_frame_and_resets_on_success() {
        let now = Instant::now();
        let mut b = Backoff::default();
        assert!(b.ready(now));
        assert_eq!(b.wait(now), RETRY_BASE, "an owed read with no failure");
        let mut waits = Vec::new();
        for _ in 0..12 {
            b.fail(now, format_args!("test"));
            assert!(!b.ready(now));
            waits.push(b.wait(now));
        }
        assert_eq!(&waits[..3], &[RETRY_BASE, RETRY_BASE * 2, RETRY_BASE * 4]);
        assert_eq!(waits[11], RETRY_MAX);
        b.succeed("test");
        assert!(b.ready(now));
        assert_eq!(b.failures, 0);
    }

    #[test]
    fn a_change_of_the_set_of_displays_waits_until_it_settles() {
        let display = |uuid: &str| meguri_core::Display {
            id: meguri_core::DisplayId(1),
            monitor: meguri_core::Monitor::named(uuid),
            name: String::new(),
            bounds: Rect::new(0.0, 0.0, 800.0, 600.0),
            visible: Rect::new(0.0, 0.0, 800.0, 600.0),
            current_space: None,
            scale: 1.0,
            fullscreen_space: false,
        };
        let t = Instant::now();
        let later = t + Duration::from_secs(1);
        let mut settling = Settling::default();
        let both = vec![display("A"), display("B")];
        let one = vec![display("A")];
        assert!(
            settling.offer(t, &[], both.clone()).is_some(),
            "the first go in"
        );
        assert!(
            settling.offer(t, &both, both.clone()).is_some(),
            "the same set"
        );
        assert!(settling.offer(t, &both, one.clone()).is_none());
        assert!(settling.offer(later, &both, one.clone()).is_none());
        assert_eq!(settling.deadline(), Some(t + SETTLE));
        // A stand-in display comes and goes: the wait starts again.
        let stand_in = vec![display("A"), display("X")];
        assert!(settling.offer(later, &both, stand_in).is_none());
        let again = later + Duration::from_secs(1);
        assert!(settling.offer(again, &both, one.clone()).is_none());
        assert!(
            settling
                .due(again + SETTLE - Duration::from_millis(1))
                .is_none()
        );
        assert_eq!(settling.due(again + SETTLE), Some(Some(one.clone())));
        assert_eq!(settling.deadline(), None);
        // A change announced ahead holds even the same set back, and with nothing
        // offered meanwhile comes due with nothing.
        assert!(settling.begin(t));
        assert!(!settling.begin(later));
        assert!(settling.offer(later, &both, both.clone()).is_none());
        assert_eq!(settling.due(later + SETTLE), Some(Some(both.clone())));
        settling.begin(t);
        assert_eq!(settling.due(t + SETTLE), Some(None));
        // After every display went away, the next ones wait too.
        assert!(settling.offer(t, &both, Vec::new()).is_none());
        assert_eq!(settling.due(t + SETTLE), Some(Some(Vec::new())));
        assert!(settling.offer(t, &[], one.clone()).is_none());
        assert_eq!(settling.due(t + SETTLE), Some(Some(one)));
    }

    #[test]
    fn a_change_announced_before_the_first_displays_ends_with_them() {
        let display = meguri_core::Display {
            id: meguri_core::DisplayId(1),
            monitor: meguri_core::Monitor::named("A"),
            name: String::new(),
            bounds: Rect::new(0.0, 0.0, 800.0, 600.0),
            visible: Rect::new(0.0, 0.0, 800.0, 600.0),
            current_space: None,
            scale: 1.0,
            fullscreen_space: false,
        };
        let t = Instant::now();
        let mut settling = Settling::default();
        assert!(settling.begin(t));
        assert!(settling.holding());
        // The first go in at once, and nothing is held any more: the core takes
        // that for the end of the change (the tapes are settled again).
        assert!(settling.offer(t, &[], vec![display]).is_some());
        assert!(!settling.holding());
        assert_eq!(settling.deadline(), None);
    }

    #[test]
    fn the_minimize_probe_looks_three_times_after_the_last_input() {
        let ms = Duration::from_millis;
        let t = Instant::now();
        let mut probe = MinimizeProbe::default();
        assert_eq!(probe.deadline(), None);
        assert!(!probe.take_due(t + ms(200)));
        probe.arm(t);
        assert_eq!(probe.deadline(), Some(t + ms(20)));
        assert!(!probe.take_due(t + ms(19)));
        probe.arm(t + ms(10));
        assert_eq!(probe.deadline(), Some(t + ms(30)));
        assert!(!probe.take_due(t + ms(29)));
        assert!(probe.take_due(t + ms(30)));
        assert!(!probe.take_due(t + ms(30)), "done with");
        assert_eq!(probe.deadline(), Some(t + ms(70)));
        assert!(probe.take_due(t + ms(70)));
        assert_eq!(probe.deadline(), Some(t + ms(140)));
        assert!(probe.take_due(t + ms(140)));
        assert_eq!(probe.deadline(), None);
        probe.arm(t);
        assert!(probe.take_due(t + ms(200)));
        assert_eq!(probe.deadline(), None);
    }
}
