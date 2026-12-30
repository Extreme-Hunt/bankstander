//! Offline, the app doesn't keep asking: shared by the workers of one source (the map
//! data; the item icons), after a request fails for want of the network no request goes out
//! until [`RETRY_AFTER`] has passed since, then one each [`RETRY_AFTER`] (whether or
//! not the one before has ended: on a network change a request can hang on a connection
//! to the network left behind until its own timeout, minutes on). Which failures count as
//! offline is the caller's to say: the map counts every HTTP error, an error answer from
//! the server (404, 503 and the like) as much as no answer, so only a reply the client
//! accepts ends the spell; the icons only no answer (an answer RuneLite gave, a 404 or a
//! 503, is that icon's alone). A request that began before the spell's end failing after it
//! says nothing about the network now, and starts no spell. Only requests are held back:
//! what is cached on disk is read as ever.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Instant;

use crate::icons::RETRY_AFTER;

#[derive(Default)]
pub(crate) struct Backoff {
    pub(crate) spell: Mutex<Spell>,
    /// Offline spells that have ended (changed under `spell`'s lock).
    recoveries: AtomicU64,
}

#[derive(Default)]
pub(crate) struct Spell {
    /// The last failure of the spell going on.
    pub(crate) failed_at: Option<Instant>,
    /// When the last request of the spell going on was let out to try whether it is over.
    tried_at: Option<Instant>,
}

/// A request [`Backoff::begin`] let out: the spells ended when it began.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Ticket {
    epoch: u64,
}

impl Backoff {
    /// A request may go out at `now`: always outside a spell; in one, a single request
    /// once [`RETRY_AFTER`] has passed since its last failure and since the last one let
    /// out to try. `None`: held back.
    pub(crate) fn begin(&self, now: Instant) -> Option<Ticket> {
        let mut s = self.spell.lock().unwrap_or_else(|e| e.into_inner());
        let ticket = Ticket { epoch: self.recoveries() };
        let Some(failed) = s.failed_at else { return Some(ticket) };
        let last = s.tried_at.map_or(failed, |t| t.max(failed));
        if now.saturating_duration_since(last) < RETRY_AFTER {
            return None;
        }
        s.tried_at = Some(now);
        Some(ticket)
    }

    /// The request `ticket` let out ended: it `reached` the server or not. True when
    /// this failure starts a spell: the one to log. A failure of a request that began
    /// before a spell ended is not counted.
    pub(crate) fn end(&self, ticket: Ticket, reached: bool, now: Instant) -> bool {
        let mut s = self.spell.lock().unwrap_or_else(|e| e.into_inner());
        if reached {
            s.tried_at = None;
            if s.failed_at.take().is_some() {
                self.recoveries.fetch_add(1, Ordering::SeqCst);
            }
            false
        } else if ticket.epoch != self.recoveries() {
            false
        } else {
            s.failed_at.replace(now).is_none()
        }
    }

    /// Tests: as if `d` more had passed since what the spell remembers.
    #[cfg(test)]
    pub(crate) fn backdate(&self, d: std::time::Duration) {
        let s = &mut *self.spell.lock().unwrap();
        for at in [&mut s.failed_at, &mut s.tried_at].into_iter().flatten() {
            *at -= d;
        }
    }

    /// Offline spells that have ended so far: a worker notes it before a request, so a
    /// failure from a spell that is over by the time it is seen can be told apart.
    pub(crate) fn recoveries(&self) -> u64 {
        self.recoveries.load(Ordering::SeqCst)
    }

    /// `request()` if the spell lets it go out, else `held()` without asking. A result
    /// `offline` says failed for want of the network; any other reached the server. A
    /// failure that starts a spell is logged, as is the end of one, naming `what` ("map
    /// data").
    pub(crate) fn request<T, E: std::fmt::Display>(
        &self,
        what: &str,
        request: impl FnOnce() -> Result<T, E>,
        offline: impl FnOnce(&E) -> bool,
        held: impl FnOnce() -> E,
    ) -> Result<T, E> {
        let Some(ticket) = self.begin(Instant::now()) else { return Err(held()) };
        let r = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(request)) {
            Ok(r) => r,
            Err(p) => {
                self.end(ticket, false, Instant::now());
                std::panic::resume_unwind(p)
            }
        };
        match &r {
            Err(e) if offline(e) => {
                if self.end(ticket, false, Instant::now()) {
                    log::warn!("{what} can't be fetched (asking again in {} s): {e}", RETRY_AFTER.as_secs());
                }
            }
            _ => {
                if self.end(ticket, true, Instant::now()) {
                    log::info!("{what} can be fetched again");
                }
            }
        }
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn backoff_spells() {
        let b = Backoff::default();
        let t = Instant::now();
        let first = b.begin(t).expect("free");
        assert!(b.end(first, false, t), "the first failure starts a spell");
        assert!(b.begin(t + Duration::from_secs(29)).is_none(), "held back");
        let tried = b.begin(t + RETRY_AFTER).expect("one tried");
        assert!(b.begin(t + RETRY_AFTER).is_none(), "only one at a time");
        assert!(!b.end(tried, false, t + RETRY_AFTER), "the same spell");
        assert!(b.begin(t + RETRY_AFTER + Duration::from_secs(1)).is_none(), "held back again");
        let tried = b.begin(t + 2 * RETRY_AFTER).expect("tried again");
        assert!(!b.end(tried, true, t + 2 * RETRY_AFTER));
        assert_eq!(b.recoveries(), 1);
        assert!(b.begin(t + 2 * RETRY_AFTER).is_some() && b.begin(t + 2 * RETRY_AFTER).is_some(), "free again");
    }

    /// A request let out to try that hangs (on a connection to a network left behind)
    /// holds the others back only for the wait: then another is let out. One that ended
    /// a spell ends it however the hanging one ends; that one failing then is no new spell.
    #[test]
    fn a_hanging_try_holds_back_only_for_the_wait() {
        let b = Backoff::default();
        let t = Instant::now();
        let first = b.begin(t).expect("free");
        assert!(b.end(first, false, t), "a spell starts");
        let hanging = b.begin(t + RETRY_AFTER).expect("one tried");
        assert!(b.begin(t + RETRY_AFTER + Duration::from_secs(29)).is_none(), "held back while it is new");
        let next = b.begin(t + 2 * RETRY_AFTER).expect("the wait over: another tried");
        assert!(b.begin(t + 2 * RETRY_AFTER).is_none(), "only one each wait");
        assert!(!b.end(next, true, t + 2 * RETRY_AFTER), "it got through");
        assert_eq!(b.recoveries(), 1);
        assert!(!b.end(hanging, false, t + 3 * RETRY_AFTER), "the old one failing at last");
        assert!(b.spell.lock().unwrap().failed_at.is_none(), "no new spell");
        assert!(b.begin(t + 3 * RETRY_AFTER).is_some());
    }

    /// A request held back is not made; one that fails for want of the network starts a
    /// spell, any other result (an error that reached the server too) doesn't.
    #[test]
    fn request_is_held_in_a_spell() {
        let b = Backoff::default();
        let offline = |e: &String| e == "offline";
        let held = || "held".to_string();
        assert_eq!(b.request("x", || Err::<(), _>("404".to_string()), offline, held), Err("404".into()));
        assert!(b.spell.lock().unwrap().failed_at.is_none(), "reached the server");
        assert_eq!(b.request("x", || Err::<(), _>("offline".to_string()), offline, held), Err("offline".into()));
        assert_eq!(b.request("x", || -> Result<(), String> { panic!("asked in a spell") }, offline, held), Err("held".into()));
        b.spell.lock().unwrap().failed_at = Some(Instant::now() - RETRY_AFTER);
        assert_eq!(b.request("x", || Ok::<_, String>(1), offline, held), Ok(1));
        assert_eq!(b.recoveries(), 1);
    }
}
