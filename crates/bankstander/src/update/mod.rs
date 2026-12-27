//! The self-updater: once a day it asks GitHub for the newest release's tag, and an update
//! is installed only on the user's click, only as the release's signed list says (see
//! `docs/plans/2026-12-27-updater.md`). Pure logic here; egui in `ui/`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, SystemTime};

use crate::background::Repaint;
use check::{CheckError, State};
use net::Web;
use version::Version;

pub(crate) mod check;
pub(crate) mod net;
pub(crate) mod open;
// Read by phase 2's downloads (docs/plans/2026-12-27-updater.md).
#[allow(dead_code)]
pub(crate) mod signed;
pub(crate) mod version;

/// The updater's folder (its `state.txt`, and later its downloads), in the app's private
/// storage beside the drafts: on the desktop `%LOCALAPPDATA%\bankstander\update` (or inside
/// any other cache folder), on Android `<app data>/no_backup/update`. Machine state, so
/// never in the sync folder, which PCs may share.
pub(crate) fn dir_for(cache_dir: &Path) -> PathBuf {
    dir_on(cache_dir, cfg!(target_os = "android"))
}

/// [`dir_for`] for `android` or not.
fn dir_on(cache_dir: &Path, android: bool) -> PathBuf {
    let drafts = crate::drafts::dir_on(cache_dir, android);
    drafts.parent().unwrap_or(cache_dir).join("update")
}

/// What Settings says of the check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Status {
    /// No check has worked yet (and none failed in this run).
    NotYet,
    Checking,
    /// This build is the newest, as found by the check at that time.
    Newest(Version, SystemTime),
    /// A newer version is out; with why the last check failed, if it did since that was
    /// found.
    Newer(Version, Option<CheckError>),
    /// The last check failed, and no newer version is known.
    Failed(CheckError),
}

/// What was tapped in the update banner (or in Settings › Updates, which offers the
/// same). Here rather than in `ui::update_banner`: the controller's `Outcome` carries it,
/// and the controller never names the UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BannerTap {
    Update,
    Download,
    Close,
}

/// The check in the app: when it is due, the one running, what it found (kept in
/// `state.txt`) and the banner closed.
pub(crate) struct Updates {
    dir: PathBuf,
    web: Arc<dyn Web>,
    state: State,
    rx: Option<Receiver<Result<Version, CheckError>>>,
    /// The running check was asked for (Settings › Check for updates).
    manual: bool,
    /// The end and length of the wait after the last failure in this run.
    failed: Option<(SystemTime, Duration)>,
    /// The last check's failure, until one works.
    last_error: Option<CheckError>,
}

impl Updates {
    /// The check kept in `dir` (its `state.txt`), asking `web`.
    pub(crate) fn new(dir: PathBuf, web: Arc<dyn Web>) -> Updates {
        let state = check::load(&dir);
        Updates { dir, web, state, rx: None, manual: false, failed: None, last_error: None }
    }

    /// Polls a running check, starts one that is due (`auto`: setting on and settings known); when to look again.
    pub(crate) fn tick(&mut self, repaint: &Repaint, auto: bool, now: SystemTime) -> Option<Duration> {
        if let Some(rx) = &self.rx {
            let r = match rx.try_recv() {
                Ok(r) => r,
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Disconnected) => Err(CheckError::Offline("the check stopped without an answer".into())),
            };
            self.rx = None;
            self.finished(r, now);
        }
        if !auto || self.web.is_offline() {
            return None;
        }
        let wait = check::next_check(&self.state, self.failed, now);
        if wait > Duration::ZERO {
            return Some(wait);
        }
        self.start(repaint, false);
        None
    }

    /// Starts a check now, whatever the setting (Settings › Check for updates); none while
    /// one runs.
    pub(crate) fn check_now(&mut self, repaint: &Repaint) {
        if self.rx.is_some() {
            self.manual = true;
        } else {
            self.start(repaint, true);
        }
    }

    fn start(&mut self, repaint: &Repaint, manual: bool) {
        let web = self.web.clone();
        self.manual = manual;
        self.rx = Some(crate::background::spawn(
            repaint,
            move || net::fetch_latest(web.as_ref()),
            |_| Err(CheckError::Offline("the check stopped with an error".into())),
        ));
    }

    /// Takes in a check's result at `now`: a version is kept on disk, a failure only for
    /// this run.
    fn finished(&mut self, r: Result<Version, CheckError>, now: SystemTime) {
        let asked = if std::mem::take(&mut self.manual) { " (asked for)" } else { "" };
        match r {
            Ok(v) => {
                if v > Version::this() {
                    log::info!("update check{asked}: {v} is out");
                } else {
                    log::info!("update check{asked}: newest");
                }
                self.failed = None;
                self.last_error = None;
                self.state.checked = Some(now);
                self.state.latest = Some(v);
                self.store();
            }
            Err(e) => {
                log::info!("update check failed{asked}: {}", e.for_log());
                let wait = check::retry_after(&e);
                self.failed = Some((now + wait, wait));
                self.last_error = Some(e);
            }
        }
    }

    fn store(&self) {
        if let Err(e) = check::store(&self.dir, &self.state) {
            log::warn!("keeping the update check's state failed: {}", e.kind());
        }
    }

    pub(crate) fn status(&self) -> Status {
        if self.rx.is_some() {
            return Status::Checking;
        }
        let this = Version::this();
        if let Some(v) = self.state.latest.filter(|&v| v > this) {
            return Status::Newer(v, self.last_error.clone());
        }
        if let Some(e) = &self.last_error {
            return Status::Failed(e.clone());
        }
        match self.state.checked {
            Some(at) => Status::Newest(this, at),
            None => Status::NotYet,
        }
    }

    /// The version the banner offers: newer, not closed, setting on.
    pub(crate) fn banner(&self, notify: bool) -> Option<Version> {
        let v = self.state.latest.filter(|&v| notify && v > Version::this())?;
        self.state.closed.is_none_or(|closed| v > closed).then_some(v)
    }

    /// Hides the banner until a newer version than the one it offers (kept on disk).
    pub(crate) fn close_banner(&mut self) {
        self.state.closed = self.state.latest;
        self.store();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dir_for_is_beside_drafts_and_in_no_backup_on_android() {
        assert_eq!(dir_on(Path::new("/data/user/0/app/cache"), true), Path::new("/data/user/0/app/no_backup/update"));
        assert_eq!(dir_on(Path::new("C:/x/bankstander/cache"), false), Path::new("C:/x/bankstander/update"));
        assert_eq!(dir_on(Path::new("/tmp/t"), false), Path::new("/tmp/t/update"));
        assert_eq!(dir_on(Path::new("/tmp/t"), true), Path::new("/tmp/t/update"));
        for (cache, android) in [("/data/user/0/app/cache", true), ("/home/u/bankstander/cache", false), ("/tmp/t", false)] {
            let drafts = crate::drafts::dir_on(Path::new(cache), android);
            assert_eq!(dir_on(Path::new(cache), android).parent(), drafts.parent(), "{cache}");
        }
    }

    use super::net::FakeWeb;
    use std::time::UNIX_EPOCH;

    fn now() -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(1_800_000_000)
    }

    /// This build's version with `x` added to its major number.
    fn major(x: u32) -> Version {
        let this = Version::this().to_string();
        let major: u32 = this.split('.').next().unwrap().parse().unwrap();
        Version::parse(&format!("{}.0.0", major + x)).unwrap()
    }

    fn latest(v: Version) -> Vec<u8> {
        format!(r#"{{"tag_name":"v{v}"}}"#).into_bytes()
    }

    /// A fresh folder for one test.
    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join("bankstander-update-tests").join(format!("{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn quiet() -> Repaint {
        Repaint::new(|| {})
    }

    /// Ticks until no check runs; the last tick's answer.
    fn settle(u: &mut Updates, auto: bool, at: SystemTime) -> Option<Duration> {
        let start = std::time::Instant::now();
        loop {
            let next = u.tick(&quiet(), auto, at);
            if u.rx.is_none() {
                return next;
            }
            assert!(start.elapsed() < Duration::from_secs(10), "the check never finished");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn calls(web: &FakeWeb) -> usize {
        web.calls.lock().unwrap().len()
    }

    #[test]
    fn no_request_while_the_setting_is_off_or_settings_unknown() {
        let dir = folder("off");
        let web = Arc::new(FakeWeb::default());
        web.answer(check::LATEST_URL, Ok(latest(major(1))));
        let mut u = Updates::new(dir.clone(), web.clone());
        // `auto` is false while the setting is off or the settings aren't read yet.
        for at in [now(), now() + Duration::from_secs(2 * 86_400)] {
            assert_eq!(settle(&mut u, false, at), None);
        }
        assert_eq!(calls(&web), 0);
        assert_eq!(u.status(), Status::NotYet);
        assert_eq!(u.banner(true), None);
        assert!(!dir.exists(), "nothing written");
        // Once it may: one check.
        assert_eq!(settle(&mut u, true, now()), Some(check::AFTER_SUCCESS));
        assert_eq!(calls(&web), 1);
        // Without a network (every UI test's app) nothing starts by itself, nothing waits.
        let mut offline = Updates::new(dir.join("offline"), Arc::new(net::Offline));
        assert_eq!(offline.tick(&quiet(), true, now()), None);
        assert!(offline.rx.is_none());
        assert_eq!(offline.status(), Status::NotYet);
        offline.check_now(&quiet());
        settle(&mut offline, false, now());
        assert!(matches!(offline.status(), Status::Failed(CheckError::Offline(_))), "asked for, it says why");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_check_runs_once_and_not_again_within_a_day() {
        let dir = folder("daily");
        let web = Arc::new(FakeWeb::default());
        web.answer(check::LATEST_URL, Ok(latest(major(1))));
        let mut u = Updates::new(dir.clone(), web.clone());
        assert_eq!(u.status(), Status::NotYet);
        assert_eq!(u.tick(&quiet(), true, now()), None, "started");
        assert_eq!(u.status(), Status::Checking);
        assert_eq!(settle(&mut u, true, now()), Some(check::AFTER_SUCCESS));
        assert_eq!(u.status(), Status::Newer(major(1), None));
        assert_eq!(u.banner(true), Some(major(1)));
        for _ in 0..3 {
            assert_eq!(settle(&mut u, true, now() + Duration::from_secs(3600)), Some(Duration::from_secs(23 * 3600)));
        }
        assert_eq!(calls(&web), 1);
        // The next run on the same folder knows: no request within the day.
        let mut again = Updates::new(dir.clone(), web.clone());
        assert_eq!(again.status(), Status::Newer(major(1), None));
        assert_eq!(settle(&mut again, true, now() + Duration::from_secs(3600)), Some(Duration::from_secs(23 * 3600)));
        assert_eq!(calls(&web), 1);
        // A day later it asks again; nothing newer than this build is the newest.
        web.answer(check::LATEST_URL, Ok(latest(Version::this())));
        let later = now() + check::AFTER_SUCCESS;
        assert_eq!(settle(&mut again, true, later), Some(check::AFTER_SUCCESS));
        assert_eq!(calls(&web), 2);
        assert_eq!(again.status(), Status::Newest(Version::this(), later));
        assert_eq!(again.banner(true), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_check_is_quiet_and_retried_after_five_minutes() {
        let dir = folder("failed");
        let web = Arc::new(FakeWeb::default());
        let mut u = Updates::new(dir.clone(), web.clone());
        assert_eq!(settle(&mut u, true, now()), Some(check::AFTER_FAILURE));
        assert!(matches!(u.status(), Status::Failed(CheckError::Offline(_))), "{:?}", u.status());
        assert_eq!(u.banner(true), None);
        assert_eq!(check::load(&dir), State::default(), "a failure isn't kept");
        assert_eq!(settle(&mut u, true, now() + Duration::from_secs(60)), Some(Duration::from_secs(240)));
        assert_eq!(calls(&web), 1);
        // Five minutes on, it asks again.
        web.answer(check::LATEST_URL, Ok(latest(major(1))));
        let later = now() + check::AFTER_FAILURE;
        assert_eq!(settle(&mut u, true, later), Some(check::AFTER_SUCCESS));
        assert_eq!(calls(&web), 2);
        assert_eq!(u.status(), Status::Newer(major(1), None));
        // GitHub refusing waits an hour.
        let refused_dir = folder("refused");
        let mut refused = Updates::new(refused_dir.clone(), web.clone());
        web.answer(check::LATEST_URL, Err(429));
        assert_eq!(settle(&mut refused, true, now()), Some(check::AFTER_REFUSED));
        assert_eq!(refused.status(), Status::Failed(CheckError::Refused(429)));
        assert!(!refused_dir.exists(), "a failure isn't kept");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_known_newer_version_outlives_a_failed_check() {
        let dir = folder("newer-then-failed");
        let web = Arc::new(FakeWeb::default());
        web.answer(check::LATEST_URL, Ok(latest(major(1))));
        let mut u = Updates::new(dir.clone(), web.clone());
        settle(&mut u, true, now());
        web.answer(check::LATEST_URL, Err(503));
        u.check_now(&quiet());
        settle(&mut u, true, now());
        assert_eq!(u.status(), Status::Newer(major(1), Some(CheckError::Answer("GitHub answered HTTP 503".into()))));
        // The next check that works drops the failure.
        web.answer(check::LATEST_URL, Ok(latest(major(1))));
        u.check_now(&quiet());
        settle(&mut u, true, now());
        assert_eq!(u.status(), Status::Newer(major(1), None));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_closed_version_stays_closed_and_a_newer_one_shows() {
        let dir = folder("closed");
        let web = Arc::new(FakeWeb::default());
        web.answer(check::LATEST_URL, Ok(latest(major(1))));
        let mut u = Updates::new(dir.clone(), web.clone());
        settle(&mut u, true, now());
        assert_eq!(u.banner(true), Some(major(1)));
        assert_eq!(u.banner(false), None, "the setting off");
        u.close_banner();
        assert_eq!(u.banner(true), None);
        assert_eq!(u.status(), Status::Newer(major(1), None), "Settings still says so");
        let mut again = Updates::new(dir.clone(), web.clone());
        assert_eq!(again.banner(true), None, "closed for good");
        // A newer one shows.
        web.answer(check::LATEST_URL, Ok(latest(major(2))));
        settle(&mut again, true, now() + check::AFTER_SUCCESS);
        assert_eq!(again.banner(true), Some(major(2)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn manual_check_runs_with_the_setting_off_but_no_banner() {
        let dir = folder("manual");
        let web = Arc::new(FakeWeb::default());
        web.answer(check::LATEST_URL, Ok(latest(major(1))));
        let mut u = Updates::new(dir.clone(), web.clone());
        u.check_now(&quiet());
        u.check_now(&quiet());
        assert_eq!(u.status(), Status::Checking);
        assert_eq!(settle(&mut u, false, now()), None, "nothing scheduled with the setting off");
        assert_eq!(calls(&web), 1, "one request");
        assert_eq!(u.status(), Status::Newer(major(1), None));
        assert_eq!(u.banner(false), None);
        // Asked for again within the day: it asks.
        u.check_now(&quiet());
        settle(&mut u, false, now() + Duration::from_secs(60));
        assert_eq!(calls(&web), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
