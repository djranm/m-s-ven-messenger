//! Presence (ARCHITECTURE §5.5): per-contact views from `PresenceUpdate`s and the
//! active alert (F029). Last seen (F024) is a server-authorized coarse bucket,
//! not inferred from local wall-clock timestamps.
//!
//! The tracker is pure state plus an explicit `now`, so the alert rules are unit
//! testable without a server or real time.

use std::collections::HashMap;

use msv_proto::wire;

use crate::api::types::{DeviceKind, LastSeen, PresenceState, PresenceView};
use crate::keys::{Id, id_from};

/// A contact must have had no ACTIVE device for this long before becoming active
/// again raises an alert; also the per-contact debounce.
pub const ACTIVE_ALERT_QUIET_MS: i64 = 15 * 60 * 1000;

#[derive(Debug, Default)]
struct Entry {
    view: PresenceView,
    active: bool,
    /// Since when we know the account had no ACTIVE device; `None` if unknown
    /// (never seen, or we were disconnected and can't know what happened meanwhile).
    inactive_since: Option<i64>,
    last_alert: Option<i64>,
}

/// The outcome of applying one update.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Applied {
    pub account: Option<Id>,
    /// The new view, if it changed.
    pub changed: Option<PresenceView>,
    /// Device that triggered an active alert.
    pub alert: Option<DeviceKind>,
}

#[derive(Debug, Default)]
pub struct Tracker {
    accounts: HashMap<Id, Entry>,
}

fn rank(s: PresenceState) -> u8 {
    match s {
        PresenceState::Active => 2,
        PresenceState::Idle => 1,
        PresenceState::Offline => 0,
    }
}

/// Overall view: the strongest device (Active > Idle > Offline) and its kind.
pub fn view_of(upd: &wire::PresenceUpdate) -> PresenceView {
    let mut best: Option<(PresenceState, Option<DeviceKind>)> = None;
    for d in &upd.devices {
        let state = match wire::PresenceState::try_from(d.state) {
            Ok(wire::PresenceState::Active) => PresenceState::Active,
            // A connected device that hasn't said anything yet counts as idle.
            _ => PresenceState::Idle,
        };
        let kind = wire::DeviceKind::try_from(d.kind)
            .ok()
            .and_then(DeviceKind::from_wire);
        if best.is_none_or(|(s, _)| rank(state) > rank(s)) {
            best = Some((state, kind));
        }
    }
    let (overall, device) = best.unwrap_or((PresenceState::Offline, None));
    let last_seen = if overall == PresenceState::Active {
        None
    } else {
        match wire::LastSeen::try_from(upd.last_seen) {
            Ok(wire::LastSeen::Today) => Some(LastSeen::Today),
            Ok(wire::LastSeen::ThisWeek) => Some(LastSeen::ThisWeek),
            _ => None,
        }
    };
    PresenceView {
        overall,
        device,
        busy: upd.busy,
        last_seen,
    }
}

impl Tracker {
    pub fn view(&self, account: &Id) -> PresenceView {
        self.accounts
            .get(account)
            .map(|e| e.view.clone())
            .unwrap_or_default()
    }

    /// Withdraws recency while preserving live state and active-alert debounce.
    pub fn clear_recency(&mut self) -> impl Iterator<Item = (Id, PresenceView)> + '_ {
        self.accounts.iter_mut().filter_map(|(id, e)| {
            e.view.last_seen.take()?;
            Some((*id, e.view.clone()))
        })
    }

    /// Forgets a former contact immediately; a re-acceptance starts fresh.
    pub fn remove(&mut self, account: &Id) {
        self.accounts.remove(account);
    }

    /// Our connection ended: everybody is unknown (shown offline) until the next
    /// snapshot, and nobody's quiet period carries over the gap. Returns accounts
    /// whose view changed.
    pub fn reset(&mut self) -> Vec<Id> {
        let mut changed = Vec::new();
        for (id, e) in &mut self.accounts {
            if e.view != PresenceView::default() {
                changed.push(*id);
            }
            e.view = PresenceView::default();
            e.active = false;
            e.inactive_since = None;
        }
        changed
    }

    /// Applies an update at time `now`. `alerts` says whether an active alert may
    /// fire for this account (contact accepted, toggle on, we're not busy).
    pub fn apply(
        &mut self,
        upd: &wire::PresenceUpdate,
        now: i64,
        alerts: bool,
        show_recency: bool,
    ) -> Applied {
        let Ok(account) = id_from(&upd.account_id, "presence account") else {
            return Applied::default();
        };
        let mut view = view_of(upd);
        if !show_recency {
            view.last_seen = None;
        }
        let e = self.accounts.entry(account).or_default();
        let active = view.overall == PresenceState::Active;
        let mut out = Applied {
            account: Some(account),
            ..Default::default()
        };
        if active && !e.active {
            let quiet_long_enough = e
                .inactive_since
                .is_some_and(|t| now - t >= ACTIVE_ALERT_QUIET_MS);
            let debounced = e
                .last_alert
                .is_some_and(|t| now - t < ACTIVE_ALERT_QUIET_MS);
            if alerts && quiet_long_enough && !debounced {
                out.alert = Some(view.device.unwrap_or(DeviceKind::Desktop));
                e.last_alert = Some(now);
            }
            e.inactive_since = None;
        } else if !active && (e.active || e.inactive_since.is_none()) {
            e.inactive_since = Some(now);
        }
        e.active = active;
        if e.view != view {
            e.view = view.clone();
            out.changed = Some(view);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: i64 = 60 * 1000;
    const A: Id = [1; 16];

    fn upd(states: &[(wire::DeviceKind, wire::PresenceState)], busy: bool) -> wire::PresenceUpdate {
        wire::PresenceUpdate {
            account_id: A.to_vec(),
            devices: states
                .iter()
                .enumerate()
                .map(|(i, (k, s))| wire::DevicePresence {
                    device_id: vec![i as u8; 16],
                    kind: *k as i32,
                    state: *s as i32,
                })
                .collect(),
            busy,
            ..Default::default()
        }
    }
    fn active_phone() -> wire::PresenceUpdate {
        upd(
            &[
                (wire::DeviceKind::Desktop, wire::PresenceState::Idle),
                (wire::DeviceKind::Phone, wire::PresenceState::Active),
            ],
            false,
        )
    }
    fn idle() -> wire::PresenceUpdate {
        upd(
            &[(wire::DeviceKind::Desktop, wire::PresenceState::Idle)],
            false,
        )
    }
    fn offline() -> wire::PresenceUpdate {
        upd(&[], false)
    }

    #[test]
    fn strongest_device_wins() {
        let v = view_of(&active_phone());
        assert_eq!(v.overall, PresenceState::Active);
        assert_eq!(v.device, Some(DeviceKind::Phone));
        let v = view_of(&upd(
            &[(wire::DeviceKind::Phone, wire::PresenceState::Unspecified)],
            true,
        ));
        assert_eq!(
            v,
            PresenceView {
                overall: PresenceState::Idle,
                device: Some(DeviceKind::Phone),
                busy: true,
                last_seen: None,
            }
        );
        assert_eq!(view_of(&offline()), PresenceView::default());
    }

    #[test]
    fn recency_is_coarse_and_independent_of_live_presence() {
        let mut tracker = Tracker::default();
        let mut u = idle();
        u.last_seen = wire::LastSeen::Today as i32;
        assert_eq!(view_of(&u).last_seen, Some(LastSeen::Today));
        tracker.apply(&u, 0, false, false);
        assert_eq!(tracker.view(&A).last_seen, None);
        tracker.apply(&u, 0, false, true);
        assert_eq!(tracker.view(&A).last_seen, Some(LastSeen::Today));
        assert_eq!(tracker.clear_recency().count(), 1);
        assert_eq!(tracker.view(&A).overall, PresenceState::Idle);
        assert_eq!(tracker.view(&A).last_seen, None);

        let mut u = active_phone();
        u.last_seen = wire::LastSeen::Today as i32;
        assert_eq!(view_of(&u).last_seen, None);
        let mut u = offline();
        u.last_seen = 42;
        assert_eq!(view_of(&u).last_seen, None);
        u.last_seen = wire::LastSeen::ThisWeek as i32;
        tracker.apply(&u, 0, false, true);
        assert_eq!(tracker.view(&A).last_seen, Some(LastSeen::ThisWeek));
        assert_eq!(tracker.reset(), vec![A]);
        assert_eq!(tracker.view(&A), PresenceView::default());
    }

    #[test]
    fn active_alert_rules() {
        let mut t = Tracker::default();
        // First sight active: unknown history, no alert.
        let r = t.apply(&active_phone(), 0, true, false);
        assert!(r.changed.is_some() && r.alert.is_none());
        // Idle for 14 minutes then active: too short.
        t.apply(&idle(), MIN, true, false);
        assert_eq!(
            t.apply(&active_phone(), 15 * MIN - 1, true, false).alert,
            None
        );
        // Offline for 15 minutes then active: alert, naming the device.
        t.apply(&offline(), 16 * MIN, true, false);
        let r = t.apply(&active_phone(), 31 * MIN, true, false);
        assert_eq!(r.alert, Some(DeviceKind::Phone));
        // Idle 32..47: 15 min quiet and 16 min since the last alert: alert again.
        t.apply(&idle(), 32 * MIN, true, false);
        assert_eq!(
            t.apply(&active_phone(), 47 * MIN, true, false).alert,
            Some(DeviceKind::Phone)
        );
        // Debounce: quiet long enough but the previous alert is too recent.
        t.apply(&idle(), 47 * MIN + 1, true, false);
        t.last_alert_override(A, 55 * MIN);
        assert_eq!(t.apply(&active_phone(), 63 * MIN, true, false).alert, None);
        // Toggle off: no alert.
        t.apply(&idle(), 64 * MIN, true, false);
        assert_eq!(
            t.apply(&active_phone(), 200 * MIN, false, false).alert,
            None
        );
        // Unchanged update: no event.
        assert_eq!(
            t.apply(&active_phone(), 201 * MIN, true, false).changed,
            None
        );
    }

    #[test]
    fn reset_forgets_quiet_period() {
        let mut t = Tracker::default();
        t.apply(&idle(), 0, true, false);
        assert_eq!(t.reset(), vec![A]);
        assert_eq!(t.view(&A), PresenceView::default());
        // Reconnect snapshot an hour later says active: we don't know when they
        // became active, so no alert.
        assert_eq!(t.apply(&active_phone(), 60 * MIN, true, false).alert, None);
    }

    impl Tracker {
        fn last_alert_override(&mut self, a: Id, at: i64) {
            if let Some(e) = self.accounts.get_mut(&a) {
                e.last_alert = Some(at);
            }
        }
    }
}
