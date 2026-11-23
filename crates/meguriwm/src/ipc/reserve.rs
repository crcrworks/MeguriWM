//! Reservations clients hold through `reserve.set` (§5.4), per connection and
//! key, and the [`ReservedMap`] the core lays out with.
//!
//! Monitors are kept as the strings clients sent: an unknown UUID is never
//! interned with `Monitor::named` (the table lives for the process), only
//! matched against the displays the core reported, so a reservation for a
//! display that is plugged in later applies once it appears.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use meguri_core::{Insets, Monitor, MonitorReserve, ReservedMap};
use meguri_ipc::{InsetsDto, ReserveAnchor, ReserveEntryDto, ReserveOwnerDto};

/// Keys one connection may hold at once.
pub const MAX_KEYS: usize = 32;
/// Entries one `reserve.set` may carry.
pub const MAX_ENTRIES: usize = 64;
/// Longest key or monitor string, in bytes.
pub const MAX_TEXT: usize = 128;
/// Reservations of connections that are gone kept at once, over every key:
/// clients that connect, reserve and leave cannot pile them up.
pub const MAX_LINGERING: usize = 64;

#[derive(Clone, Debug)]
struct Holding {
    pid: Option<i32>,
    client: Option<String>,
    linger_ms: u32,
    entries: Vec<ReserveEntryDto>,
}

#[derive(Clone, Debug)]
struct Lingering {
    client_id: u64,
    holding: Holding,
    until: Instant,
}

#[derive(Default)]
pub struct Reserves {
    live: BTreeMap<(u64, String), Holding>,
    /// Held by connections that are gone, until their `linger_ms` passes or a
    /// connection takes the key again; the last one gone per key.
    lingering: BTreeMap<String, Lingering>,
}

impl Reserves {
    /// Replaces what `client_id` holds under `key`; no entries clears it. Also
    /// takes over the key from connections that are gone and lingering.
    pub fn set(
        &mut self,
        client_id: u64,
        pid: Option<i32>,
        client: Option<String>,
        key: String,
        linger_ms: u32,
        entries: Vec<ReserveEntryDto>,
    ) -> Result<(), String> {
        let holds = self.live.range((client_id, String::new())..);
        let held = holds.take_while(|((id, _), _)| *id == client_id).count();
        let has_key = self.live.contains_key(&(client_id, key.clone()));
        if !entries.is_empty() && !has_key && held >= MAX_KEYS {
            return Err(format!("a connection may hold at most {MAX_KEYS} keys"));
        }
        self.lingering.remove(&key);
        if entries.is_empty() {
            self.live.remove(&(client_id, key));
        } else {
            self.live.insert(
                (client_id, key),
                Holding {
                    pid,
                    client,
                    linger_ms,
                    entries,
                },
            );
        }
        Ok(())
    }

    /// `reserve.clear`: one key, or every key of `client_id`.
    pub fn clear(&mut self, client_id: u64, key: Option<&str>) {
        match key {
            Some(key) => {
                self.live.remove(&(client_id, key.to_owned()));
            }
            None => self.live.retain(|(id, _), _| *id != client_id),
        }
    }

    /// The connection is gone: what it held without a linger goes now, the rest
    /// waits out its `linger_ms`.
    pub fn disconnect(&mut self, client_id: u64, now: Instant) {
        let keys: Vec<_> = self
            .live
            .range((client_id, String::new())..)
            .take_while(|((id, _), _)| *id == client_id)
            .map(|(k, _)| k.clone())
            .collect();
        for k in keys {
            let holding = self.live.remove(&k).expect("listed above");
            if holding.linger_ms > 0 {
                let until = now + Duration::from_millis(u64::from(holding.linger_ms));
                self.lingering.insert(
                    k.1,
                    Lingering {
                        client_id,
                        holding,
                        until,
                    },
                );
            }
        }
        while self.lingering.len() > MAX_LINGERING {
            let soonest = self
                .lingering
                .iter()
                .min_by_key(|(_, l)| l.until)
                .map(|(k, _)| k.clone())
                .expect("not empty");
            self.lingering.remove(&soonest);
        }
    }

    /// Drops lingering reservations whose time is up; whether any went.
    pub fn expire(&mut self, now: Instant) -> bool {
        let before = self.lingering.len();
        self.lingering.retain(|_, l| l.until > now);
        self.lingering.len() != before
    }

    /// When the next lingering reservation runs out.
    pub fn next_expiry(&self) -> Option<Instant> {
        self.lingering.values().map(|l| l.until).min()
    }

    fn holdings(&self) -> impl Iterator<Item = (u64, &str, &Holding)> {
        let live = self.live.iter().map(|((id, k), h)| (*id, k.as_str(), h));
        let lingering = self
            .lingering
            .iter()
            .map(|(k, l)| (l.client_id, k.as_str(), &l.holding));
        live.chain(lingering)
    }

    /// `query.reserves`.
    pub fn owners(&self) -> Vec<ReserveOwnerDto> {
        self.holdings()
            .map(|(client_id, key, h)| ReserveOwnerDto {
                client_id,
                pid: h.pid,
                client: h.client.clone(),
                key: key.to_owned(),
                entries: h.entries.clone(),
            })
            .collect()
    }

    /// Every reservation merged, for the displays in `known` (UUIDs as the core
    /// reported them, matched without regard to case); entries for other
    /// displays wait.
    pub fn synthesize(&self, known: &[String]) -> ReservedMap {
        let mut map = ReservedMap::default();
        for (_, _, h) in self.holdings() {
            for entry in &h.entries {
                let reserve = reserve_of(entry);
                if entry.monitor == "*" {
                    map.reserve_global(reserve);
                } else if let Some(uuid) = known
                    .iter()
                    .find(|u| u.eq_ignore_ascii_case(&entry.monitor))
                {
                    // Only a UUID the core already has is interned.
                    map.reserve(Monitor::named(uuid), reserve);
                }
            }
        }
        map
    }
}

fn insets(i: InsetsDto) -> Insets {
    Insets::new(i.top, i.right, i.bottom, i.left)
}

fn reserve_of(entry: &ReserveEntryDto) -> MonitorReserve {
    let mut r = MonitorReserve::default();
    match entry.anchor {
        ReserveAnchor::Visible => r.visible = insets(entry.insets),
        ReserveAnchor::Bounds => r.bounds = insets(entry.insets),
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(monitor: &str, anchor: ReserveAnchor, top: f64) -> ReserveEntryDto {
        ReserveEntryDto {
            monitor: monitor.into(),
            anchor,
            insets: InsetsDto {
                top,
                ..Default::default()
            },
        }
    }

    #[test]
    fn merges_by_edge_and_waits_for_unknown_monitors() {
        let mut r = Reserves::default();
        let a = "RESERVE-TEST-A".to_owned();
        r.set(
            1,
            None,
            None,
            "bar".into(),
            0,
            vec![
                entry("reserve-test-a", ReserveAnchor::Visible, 30.0),
                entry("RESERVE-TEST-B", ReserveAnchor::Bounds, 10.0),
            ],
        )
        .unwrap();
        r.set(
            2,
            None,
            None,
            "dock".into(),
            0,
            vec![entry("*", ReserveAnchor::Visible, 5.0)],
        )
        .unwrap();
        let map = r.synthesize(std::slice::from_ref(&a));
        assert_eq!(map.global.visible.top, 5.0);
        assert_eq!(map.monitors.len(), 1);
        assert_eq!(map.of(Monitor::named(&a)).visible.top, 30.0);

        let b = "RESERVE-TEST-B".to_owned();
        let map = r.synthesize(&[a, b.clone()]);
        assert_eq!(map.of(Monitor::named(&b)).bounds.top, 10.0);
    }

    #[test]
    fn linger_and_takeover() {
        let mut r = Reserves::default();
        let now = Instant::now();
        let e = vec![entry("*", ReserveAnchor::Visible, 20.0)];
        r.set(1, None, None, "bar".into(), 100, e.clone()).unwrap();
        r.set(1, None, None, "tmp".into(), 0, e.clone()).unwrap();
        r.disconnect(1, now);
        assert_eq!(r.owners().len(), 1);
        assert!(!r.synthesize(&[]).is_empty());
        assert!(!r.expire(now + Duration::from_millis(50)));
        r.set(2, None, None, "bar".into(), 0, e).unwrap();
        assert_eq!(r.owners()[0].client_id, 2);
        assert_eq!(r.next_expiry(), None);
        r.disconnect(2, now);
        assert!(r.synthesize(&[]).is_empty());
    }

    #[test]
    fn lingering_is_one_per_key_and_capped() {
        let mut r = Reserves::default();
        let now = Instant::now();
        let e = vec![entry("*", ReserveAnchor::Visible, 1.0)];
        for id in 1..=3 {
            r.set(id, None, None, "bar".into(), 100, e.clone()).unwrap();
            r.disconnect(id, now);
        }
        let owners = r.owners();
        assert_eq!(owners.len(), 1);
        assert_eq!(owners[0].client_id, 3, "the last one gone");
        for id in 10..10 + MAX_LINGERING as u64 + 5 {
            r.set(id, None, None, format!("k{id}"), 100, e.clone())
                .unwrap();
            r.disconnect(id, now);
        }
        assert_eq!(r.owners().len(), MAX_LINGERING);
    }

    #[test]
    fn key_limit() {
        let mut r = Reserves::default();
        let e = vec![entry("*", ReserveAnchor::Visible, 1.0)];
        for i in 0..MAX_KEYS {
            r.set(1, None, None, format!("k{i}"), 0, e.clone()).unwrap();
        }
        assert!(r.set(1, None, None, "over".into(), 0, e.clone()).is_err());
        r.set(1, None, None, "k0".into(), 0, e).unwrap();
        r.clear(1, None);
        assert!(r.owners().is_empty());
    }
}
