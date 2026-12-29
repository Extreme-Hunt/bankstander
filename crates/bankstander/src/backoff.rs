//! Offline, the app doesn't keep asking: shared by the workers of one source (the map
//! pictures, the map data), after a request fails for want of the network no request goes
//! out until [`RETRY_AFTER`] has passed since, then one at a time; one that reaches the
//! server ends the spell. Only requests are held back: what is cached on disk is read as
//! ever.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Instant;

use crate::icons::RETRY_AFTER;

#[derive(Default)]
pub(crate) struct Backoff {
    pub(crate) spell: Mutex<Spell>,
    /// Offline spells that have ended.
    recoveries: AtomicU64,
}

#[derive(Default)]
pub(crate) struct Spell {
    /// The last failure of the spell going on.
    pub(crate) failed_at: Option<Instant>,
    /// A request is trying whether the spell is over.
    probing: bool,
}

impl Backoff {
    /// Whether a request may go out at `now`: always outside a spell; in one, a single
    /// request once [`RETRY_AFTER`] has passed since its last failure.
    pub(crate) fn begin(&self, now: Instant) -> bool {
        let Ok(mut s) = self.spell.lock() else { return true };
        match s.failed_at {
            None => true,
            Some(at) if !s.probing && now.saturating_duration_since(at) >= RETRY_AFTER => {
                s.probing = true;
                true
            }
            Some(_) => false,
        }
    }

    /// A request [`Backoff::begin`] let out ended: it `reached` the server or not. True
    /// when this failure starts a spell: the one to log.
    pub(crate) fn end(&self, reached: bool, now: Instant) -> bool {
        let Ok(mut s) = self.spell.lock() else { return false };
        s.probing = false;
        if reached {
            if s.failed_at.take().is_some() {
                self.recoveries.fetch_add(1, Ordering::SeqCst);
            }
            false
        } else {
            s.failed_at.replace(now).is_none()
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
    /// pictures").
    pub(crate) fn request<T, E: std::fmt::Display>(
        &self,
        what: &str,
        request: impl FnOnce() -> Result<T, E>,
        offline: impl FnOnce(&E) -> bool,
        held: impl FnOnce() -> E,
    ) -> Result<T, E> {
        if !self.begin(Instant::now()) {
            return Err(held());
        }
        let r = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(request)) {
            Ok(r) => r,
            Err(p) => {
                self.end(false, Instant::now());
                std::panic::resume_unwind(p)
            }
        };
        match &r {
            Err(e) if offline(e) => {
                if self.end(false, Instant::now()) {
                    log::warn!("{what} can't be fetched (asking again in {} s): {e}", RETRY_AFTER.as_secs());
                }
            }
            _ => {
                if self.end(true, Instant::now()) {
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
        assert!(b.begin(t));
        assert!(b.end(false, t), "the first failure starts a spell");
        assert!(!b.begin(t + Duration::from_secs(29)), "held back");
        assert!(b.begin(t + RETRY_AFTER), "one tried");
        assert!(!b.begin(t + RETRY_AFTER), "only one at a time");
        assert!(!b.end(false, t + RETRY_AFTER), "the same spell");
        assert!(!b.begin(t + RETRY_AFTER + Duration::from_secs(1)), "held back again");
        assert!(b.begin(t + 2 * RETRY_AFTER));
        assert!(!b.end(true, t + 2 * RETRY_AFTER));
        assert_eq!(b.recoveries(), 1);
        assert!(b.begin(t + 2 * RETRY_AFTER) && b.begin(t + 2 * RETRY_AFTER), "free again");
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
