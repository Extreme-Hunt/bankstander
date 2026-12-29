//! The game's item and NPC menus on disk: read in the background at start-up, then
//! checked against OpenRS2's newest cache at most once a week ([`CHECK_EVERY`]). A newer
//! cache is offered, never downloaded unasked ("Update menus"); "Refresh menus" always
//! rebuilds. The index and the last check live in `<cache dir>/menus`, and never in the
//! repo or APK.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use osrs_menus::{CachesJson, MenuError, MenuIndex, Validators};
use osrs_sync::{Report, ReportLine};

use crate::app::count_label;

/// The menus' folder in the cache folder `cache_dir`.
pub fn menus_dir(cache_dir: &Path) -> PathBuf {
    cache_dir.join("menus")
}

/// Where the background jobs get `caches.json` and the index: OpenRS2 (tests swap in
/// their own).
#[derive(Clone, Copy)]
pub struct Source {
    /// `caches.json`, unless it is still the one these validators came with.
    pub caches_json: fn(&Validators) -> Result<CachesJson, MenuError>,
    pub build: fn(&str) -> Result<MenuIndex, MenuError>,
}

impl Source {
    pub const OPENRS2: Source = Source { caches_json: osrs_menus::fetch_caches_json, build: osrs_menus::fetch_index_with };
}

/// What a finished check or refresh did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refreshed {
    /// The saved index is from the newest cache.
    UpToDate,
    /// A newer cache (this id) is out; nothing was downloaded but the list.
    Available(u32),
    /// A new index, already saved.
    Built(MenuIndex),
}

/// The start-up check asks OpenRS2 at most this often: a week. Its cache list is ~1.4 MB
/// and OpenRS2 sends no validators, so the conditional ask (see [`Validators`]) saves
/// nothing there; the game updates weekly. "Refresh menus" / "Update menus" ask any time.
pub const CHECK_EVERY: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// The file that keeps the last check: `<seconds since 1970> <newest cache id>`, then
/// the list's validators, if it had any: `etag <value>`, `last-modified <value>`.
const CHECKED_FILE: &str = "menus-checked.txt";

/// The last check: when it was, the newest cache it found, and what identified the list.
#[derive(Debug)]
struct LastCheck {
    at: SystemTime,
    newest: u32,
    validators: Validators,
}

/// The last check, if [`CHECKED_FILE`] is there and understood.
fn last_check(dir: &Path) -> Option<LastCheck> {
    let text = std::fs::read_to_string(dir.join(CHECKED_FILE)).ok()?;
    let mut lines = text.lines();
    let (secs, id) = lines.next()?.trim().split_once(' ')?;
    let mut validators = Validators::default();
    for line in lines.filter(|l| !l.is_empty()) {
        match line.split_once(' ')? {
            ("etag", v) => validators.etag = Some(v.to_string()),
            ("last-modified", v) => validators.last_modified = Some(v.to_string()),
            _ => return None,
        }
    }
    Some(LastCheck { at: UNIX_EPOCH + Duration::from_secs(secs.parse().ok()?), newest: id.parse().ok()?, validators })
}

/// Keeps a check's time, finding and the list's validators (one atomic write, best
/// effort: without it the next start checks again, in full).
fn note_check(dir: &Path, now: SystemTime, newest: u32, validators: &Validators) {
    let secs = now.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let mut text = format!("{secs} {newest}\n");
    // Validators come from `osrs_js5` as one header line each; a line break would make
    // the file unreadable, so such a value is not kept (the next check is a full one).
    let one_line = |v: &&String| !v.contains(['\n', '\r']);
    if let Some(v) = validators.etag.as_ref().filter(one_line) {
        text.push_str(&format!("etag {v}\n"));
    }
    if let Some(v) = validators.last_modified.as_ref().filter(one_line) {
        text.push_str(&format!("last-modified {v}\n"));
    }
    if let Err(e) = osrs_sync::write_atomic(&dir.join(CHECKED_FILE), text.as_bytes()) {
        log::warn!("noting the menus check: {e}");
    }
}

/// Why a check or refresh failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failed {
    /// It failed at the check (reading `caches.json`), before anything was built.
    pub at_check: bool,
    pub message: String,
}

impl Failed {
    fn check(message: String) -> Failed {
        Failed { at_check: true, message }
    }

    /// A failure after the check, or of the job itself.
    pub fn other(message: String) -> Failed {
        Failed { at_check: false, message }
    }
}

/// A finished background job: the start-up check (`forced` false) or "Refresh menus".
#[derive(Debug)]
pub struct MenusJob {
    pub forced: bool,
    pub result: Result<Refreshed, Failed>,
}

/// The start-up check, on a background thread: is a newer cache than `saved`'s out?
/// [`newest_cache`] says which is the newest. Nothing is built.
pub fn check(
    dir: &Path,
    saved: &MenuIndex,
    now: SystemTime,
    caches_json: impl FnOnce(&Validators) -> Result<CachesJson, MenuError>,
) -> Result<Refreshed, Failed> {
    let newest = newest_cache(dir, now, caches_json)?;
    // The saved cache was the newest when it was built, so any other newest is newer.
    Ok(if newest == saved.cache_id { Refreshed::UpToDate } else { Refreshed::Available(newest) })
}

/// The newest game cache on OpenRS2, as the weekly check finds it (the start-up check's;
/// the map's only with no check recorded, see [`map_newest`]): within [`CHECK_EVERY`] of the last check (kept in
/// `dir`) that check's finding, with nothing downloaded; otherwise `caches_json` is
/// asked, with the last list's validators ("not modified" is the last check's finding
/// again), and the check is noted.
pub fn newest_cache(dir: &Path, now: SystemTime, caches_json: impl FnOnce(&Validators) -> Result<CachesJson, MenuError>) -> Result<u32, Failed> {
    let last = last_check(dir);
    // A check from the future (the clock was turned back) is not trusted.
    let recent = last.as_ref().filter(|c| now.duration_since(c.at).is_ok_and(|age| age < CHECK_EVERY)).map(|c| c.newest);
    let newest = match recent {
        Some(id) => id,
        None => {
            let failed = |e: String| Failed::check(format!("Could not check for a newer cache: {e}"));
            let since = last.as_ref().map(|c| c.validators.clone()).unwrap_or_default();
            match caches_json(&since).map_err(|e| failed(e.to_string()))? {
                CachesJson::NotModified => {
                    let c = last.ok_or_else(|| failed("the server said nothing changed, with nothing checked before".into()))?;
                    note_check(dir, now, c.newest, &c.validators);
                    c.newest
                }
                CachesJson::Changed { json, validators } => {
                    let id = osrs_menus::newest_cache_id(&json).map_err(|e| failed(e.to_string()))?;
                    note_check(dir, now, id, &validators);
                    id
                }
            }
        }
    };
    Ok(newest)
}

/// The newest game cache the last weekly check found, whatever its age; `None` with no
/// check recorded in `dir`. Reads the record only: never asks the network.
pub fn newest_recorded(dir: &Path) -> Option<u32> {
    last_check(dir).map(|c| c.newest)
}

/// After the map's own check (with no check recorded) failed, the map asks again no
/// sooner than this in the run.
pub const NO_RECORD_RETRY: Duration = Duration::from_secs(5 * 60);

/// The map's newest game cache, asked off the UI thread: the one the last weekly check
/// recorded in `dir`, however old, with nothing asked (the start-up check stays the one
/// request for the list, and tells the map of a newer cache). With no check recorded (a
/// fresh install) it checks itself, as [`newest_cache`] does with `caches_json` (a success
/// is the weekly record from then on); after a failure, not again for
/// [`NO_RECORD_RETRY`] by `clock`.
pub fn map_newest(
    dir: PathBuf,
    caches_json: fn(&Validators) -> Result<CachesJson, MenuError>,
    clock: Arc<dyn Fn() -> SystemTime + Send + Sync>,
) -> Arc<dyn Fn() -> Option<u32> + Send + Sync> {
    let failed: Mutex<Option<SystemTime>> = Mutex::new(None);
    Arc::new(move || {
        if let Some(id) = newest_recorded(&dir) {
            return Some(id);
        }
        let now = clock();
        let mut failed = failed.lock().unwrap_or_else(|e| e.into_inner());
        // A failure "in the future" (the clock was turned back) waits from now.
        if let Some(at) = *failed {
            match now.duration_since(at) {
                Ok(waited) if waited >= NO_RECORD_RETRY => {}
                Ok(_) => return None,
                Err(_) => {
                    *failed = Some(now);
                    return None;
                }
            }
        }
        match newest_cache(&dir, now, caches_json) {
            Ok(id) => {
                *failed = None;
                Some(id)
            }
            Err(e) => {
                log::warn!("map: {}", e.message);
                *failed = Some(now);
                None
            }
        }
    })
}

/// Writes `index` into `dir` (whole, with the app's one atomic write).
pub fn save_index(dir: &Path, index: &MenuIndex) -> std::io::Result<()> {
    osrs_sync::write_atomic(&osrs_menus::index_path(dir), &osrs_menus::index_bytes(index)?)
}

/// "Refresh menus" or "Update menus", on a background thread: builds the index from the
/// newest cache and saves it into `dir`. Any failure leaves the saved file as it was. A
/// build whose place names couldn't be read keeps those of `saved` (the menus in use) when
/// they are of the same cache, so a flaky download never takes away names there were.
pub fn rebuild(
    dir: &Path,
    now: SystemTime,
    saved: Option<&MenuIndex>,
    caches_json: impl FnOnce(&Validators) -> Result<CachesJson, MenuError>,
    build: impl FnOnce(&str) -> Result<MenuIndex, MenuError>,
) -> Result<Refreshed, Failed> {
    let failed = |e: String| Failed::check(format!("Could not check for a newer cache: {e}"));
    // Asked without validators: the build needs the list itself.
    let (json, validators) = match caches_json(&Validators::default()).map_err(|e| failed(e.to_string()))? {
        CachesJson::Changed { json, validators } => (json, validators),
        CachesJson::NotModified => return Err(failed("the server said nothing changed to a request for the whole list".into())),
    };
    let mut index = build(&json).map_err(|e| Failed::other(format!("Could not build the menus: {e}")))?;
    if place_names(&index).is_none() {
        if let Some(old) = saved.filter(|s| s.cache_id == index.cache_id).and_then(place_names) {
            index = index.with_labels(Some(old.to_vec()));
        }
    }
    // Not saved, the index built is dropped too: a start-up rebuild of an older app's
    // menus then downloads it all again at the next start (rare; kept simple).
    save_index(dir, &index).map_err(|e| Failed::other(format!("Could not save the menus: {e}")))?;
    note_check(dir, now, index.cache_id, &validators);
    Ok(Refreshed::Built(index))
}

/// "cache 2778 (build 243): 12 417 items, 4 912 NPCs"
fn describe(ix: &MenuIndex) -> String {
    let build = ix.build.map(|b| format!(" (build {b})")).unwrap_or_default();
    format!("cache {}{build}: {}, {}", ix.cache_id, count_label(ix.item_count(), "item"), count_label(ix.npc_count(), "NPC"))
}

/// The place names of `ix`, if it has any: an empty list is none (it names nothing).
pub fn place_names(ix: &MenuIndex) -> Option<&[osrs_menus::MapLabel]> {
    ix.labels().filter(|l| !l.is_empty())
}

/// The Results line for menus built without place names (none could be read, and the
/// menus in use had none of the same cache to keep).
pub const NO_PLACE_NAMES: &str = "Place names couldn't be read; Refresh menus tries again.";

/// One line for Settings: what menus are in use.
pub fn status(index: Option<&MenuIndex>) -> String {
    match index {
        Some(ix) => format!("Game menus from {}", describe(ix)),
        None => "Game menus not built yet; Build makes them (until then, options come from the swap file)".into(),
    }
}

/// The line offering a newer cache's menus, under the Menus row whose button then reads
/// "Update" ("Update menus").
pub fn offer(cache_id: u32) -> String {
    format!("Newer game menus are out (cache {cache_id}). Updating downloads a few MB.")
}

/// Did the start-up check fail to reach the server while menus were saved? That is
/// shown as a quiet note, not in Results (the menus in use are fine; offline is common).
pub fn unchecked(job: &MenusJob, had_index: bool) -> bool {
    !job.forced && had_index && matches!(&job.result, Err(f) if f.at_check)
}

/// The Results entry for a finished job, if it has anything to say: a quiet start-up
/// check that found nothing new, or that could not check (see [`unchecked`]), has not.
pub fn report(job: &MenusJob, had_index: bool) -> Option<(&'static str, Report)> {
    if unchecked(job, had_index) {
        return None;
    }
    let title = if job.forced { "Refresh menus" } else { "Update menus" };
    let mut rep = Report::default();
    match &job.result {
        // Offered in Settings, not reported.
        Ok(Refreshed::UpToDate | Refreshed::Available(_)) => return None,
        Ok(Refreshed::Built(ix)) => {
            rep.ok(format!("Built the game menus from {}", describe(ix)));
            if ix.skipped > 0 {
                rep.ok(format!("{} definitions could not be read and were left out.", ix.skipped));
            }
            if place_names(ix).is_none() {
                rep.ok(NO_PLACE_NAMES.to_string());
            }
        }
        Err(e) => {
            // Not `Report::fail`: that would log it as well.
            rep.lines.push(ReportLine { ok: false, text: e.message.clone(), subject: None });
            let after = if had_index {
                format!("The current menus are kept; {title} tries again.")
            } else {
                format!("No game menus yet (options come from the swap file); {title} tries again.")
            };
            rep.ok(after);
            rep.failures = 1;
        }
    }
    Some((title, rep))
}

#[cfg(test)]
mod tests {
    use super::*;
    use osrs_menus::ItemMenus;

    fn scratch(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("bankstander-menus-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn index(cache_id: u32) -> MenuIndex {
        let lobster = ItemMenus::from_ops(["Eat", "", "", "", "Drop"], &[]);
        MenuIndex::from_parts(cache_id, Some(243), [("Lobster".into(), lobster)], [("Banker".into(), vec!["Bank".into()])])
    }

    fn caches(id: u32) -> String {
        format!(r#"[{{"id": {id}, "game": "oldschool", "environment": "live", "builds": [{{"major": 243}}], "timestamp": "2026-12-01T10:15:04Z"}}]"#)
    }

    /// The whole list, as a server without validators (OpenRS2 today) sends it.
    fn changed(id: u32) -> Result<CachesJson, MenuError> {
        Ok(CachesJson::Changed { json: caches(id), validators: Validators::default() })
    }

    fn etag(v: &str) -> Validators {
        Validators { etag: Some(v.into()), last_modified: Some("Wed, 16 Dec 2026 11:45:05 GMT".into()) }
    }

    /// A week, in hours.
    const WEEK: u64 = 7 * 24;

    fn hours(n: u64) -> Duration {
        Duration::from_secs(n * 60 * 60)
    }

    #[test]
    fn check_offers_a_newer_cache_and_never_builds() {
        let dir = scratch("check");
        let now = SystemTime::now();
        assert_eq!(check(&dir, &index(2778), now, |_: &Validators| changed(2778)), Ok(Refreshed::UpToDate));
        let dir2 = scratch("check-newer");
        assert_eq!(check(&dir2, &index(2777), now, |_: &Validators| changed(2778)), Ok(Refreshed::Available(2778)));
        assert!(osrs_menus::load_index(&dir2).is_none(), "nothing built");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&dir2);
    }

    /// The cache list is fetched at most once a week (OpenRS2 sends no validators, so a
    /// check is the whole list; the game updates weekly); in between, the last check's
    /// finding is the answer, offline too.
    #[test]
    fn check_asks_at_most_once_a_week() {
        let dir = scratch("weekly");
        let t = SystemTime::now();
        let never = |_: &Validators| -> Result<CachesJson, MenuError> { panic!("asked again within the week") };
        assert_eq!(check(&dir, &index(2777), t, |_: &Validators| changed(2778)), Ok(Refreshed::Available(2778)));
        assert_eq!(check(&dir, &index(2777), t + hours(25), never), Ok(Refreshed::Available(2778)), "a day later: remembered");
        assert_eq!(check(&dir, &index(2777), t + hours(WEEK - 1), never), Ok(Refreshed::Available(2778)), "remembered");
        assert_eq!(check(&dir, &index(2778), t + hours(1), never), Ok(Refreshed::UpToDate), "once built");
        assert_eq!(check(&dir, &index(2778), t + hours(WEEK + 1), |_: &Validators| changed(2779)), Ok(Refreshed::Available(2779)));
        // A week later than that, and offline: the failure is a check failure.
        let e = check(&dir, &index(2778), t + hours(2 * WEEK + 2), |_: &Validators| Err(MenuError::Http("archive.openrs2.org: timed out".into()))).unwrap_err();
        assert!(e.at_check && e.message.starts_with("Could not check for a newer cache") && e.message.contains("timed out"), "{e:?}");
        // A check noted in the future (the clock went back) is not trusted.
        assert_eq!(check(&dir, &index(2778), t, |_: &Validators| changed(2780)), Ok(Refreshed::Available(2780)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The map asks for the newest cache from the same weekly record as the start-up
    /// check: within the week, nothing is fetched.
    /// The map's newest cache: the record's, however old, and nothing asked.
    #[test]
    fn newest_recorded_reads_any_age_and_never_asks() {
        let dir = scratch("recorded");
        assert_eq!(newest_recorded(&dir), None, "no check yet");
        let long_ago = SystemTime::now() - hours(10 * WEEK);
        assert_eq!(newest_cache(&dir, long_ago, |_: &Validators| changed(2778)), Ok(2778));
        assert_eq!(newest_recorded(&dir), Some(2778), "a stale record still names it");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A clock tests move by hand, from `start`.
    fn hand_clock(start: SystemTime) -> (Arc<Mutex<SystemTime>>, Arc<dyn Fn() -> SystemTime + Send + Sync>) {
        let t = Arc::new(Mutex::new(start));
        let read = Arc::clone(&t);
        (t, Arc::new(move || *read.lock().unwrap()))
    }

    /// No check recorded, the network up: the map checks itself, and its finding is the
    /// weekly record from then on (asked once).
    #[test]
    fn map_newest_without_record_checks_and_records() {
        static ASKED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        fn list(_: &Validators) -> Result<CachesJson, MenuError> {
            ASKED.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            changed(2778)
        }
        let dir = scratch("map-newest-up");
        let (_, clock) = hand_clock(SystemTime::now());
        let newest = map_newest(dir.clone(), list, clock);
        assert_eq!(newest(), Some(2778));
        assert_eq!(newest_recorded(&dir), Some(2778), "recorded for the menus' check too");
        assert_eq!(newest(), Some(2778));
        assert_eq!(ASKED.load(std::sync::atomic::Ordering::SeqCst), 1, "then read from the record");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// No check recorded, the network down: one request, none more for 5 minutes, then one.
    #[test]
    fn map_newest_without_record_waits_after_a_failure() {
        static ASKED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        fn down(_: &Validators) -> Result<CachesJson, MenuError> {
            ASKED.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Err(MenuError::Http("archive.openrs2.org: no network".into()))
        }
        let asked = || ASKED.load(std::sync::atomic::Ordering::SeqCst);
        let dir = scratch("map-newest-down");
        let t0 = SystemTime::now();
        let (t, clock) = hand_clock(t0);
        let newest = map_newest(dir.clone(), down, clock);
        for s in [0, 30, 60, 150, 299] {
            *t.lock().unwrap() = t0 + Duration::from_secs(s);
            assert_eq!(newest(), None);
        }
        assert_eq!(asked(), 1, "one request in the first 5 minutes");
        *t.lock().unwrap() = t0 + NO_RECORD_RETRY;
        assert_eq!(newest(), None);
        assert_eq!(asked(), 2, "one more after 5 minutes");
        *t.lock().unwrap() = t0 + NO_RECORD_RETRY + Duration::from_secs(30);
        assert_eq!(newest(), None);
        assert_eq!(asked(), 2);
        assert_eq!(newest_recorded(&dir), None, "a failure records nothing");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A check recorded, however old: the map reads it and asks nothing.
    #[test]
    fn map_newest_with_record_never_asks() {
        let dir = scratch("map-newest-record");
        let long_ago = SystemTime::now() - hours(10 * WEEK);
        assert_eq!(newest_cache(&dir, long_ago, |_: &Validators| changed(2777)), Ok(2777));
        let (_, clock) = hand_clock(SystemTime::now());
        let newest = map_newest(dir.clone(), |_| panic!("asked for the list with a check recorded"), clock);
        for _ in 0..3 {
            assert_eq!(newest(), Some(2777));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn newest_cache_shares_the_weekly_record() {
        let dir = scratch("newest");
        let t = SystemTime::now();
        let never = |_: &Validators| -> Result<CachesJson, MenuError> { panic!("asked again within the week") };
        assert_eq!(check(&dir, &index(2777), t, |_: &Validators| changed(2778)), Ok(Refreshed::Available(2778)));
        assert_eq!(newest_cache(&dir, t + hours(WEEK - 1), never), Ok(2778));
        // And a check of its own is the start-up check's record too.
        let dir2 = scratch("newest-first");
        assert_eq!(newest_cache(&dir2, t, |_: &Validators| changed(2779)), Ok(2779));
        assert_eq!(check(&dir2, &index(2779), t + hours(1), never), Ok(Refreshed::UpToDate));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&dir2);
    }

    /// After a week the list is asked for with the last list's validators; a 304 counts
    /// as a check that found nothing newer than the last one (and is noted as a check).
    #[test]
    fn a_not_modified_list_is_a_check_with_the_last_finding() {
        let dir = scratch("conditional");
        let t = SystemTime::now();
        let first = |since: &Validators| {
            assert!(since.is_empty(), "nothing to ask with yet: {since:?}");
            Ok(CachesJson::Changed { json: caches(2778), validators: etag("\"v1\"") })
        };
        assert_eq!(check(&dir, &index(2777), t, first), Ok(Refreshed::Available(2778)));
        let same = |since: &Validators| {
            assert_eq!(since, &etag("\"v1\""), "asked with the last list's validators");
            Ok(CachesJson::NotModified)
        };
        assert_eq!(check(&dir, &index(2777), t + hours(WEEK + 1), same), Ok(Refreshed::Available(2778)));
        assert_eq!(check(&dir, &index(2778), t + hours(WEEK + 1), |_: &Validators| Ok(CachesJson::NotModified)), Ok(Refreshed::UpToDate));
        let never = |_: &Validators| -> Result<CachesJson, MenuError> { panic!("asked again within the week") };
        assert_eq!(check(&dir, &index(2777), t + hours(WEEK + 2), never), Ok(Refreshed::Available(2778)), "the 304 was noted");
        // A newer list replaces the validators; one without any leaves none to ask with.
        let newer = |_: &Validators| Ok(CachesJson::Changed { json: caches(2779), validators: etag("\"v2\"") });
        assert_eq!(check(&dir, &index(2778), t + hours(2 * WEEK + 2), newer), Ok(Refreshed::Available(2779)));
        let asked = |since: &Validators| {
            assert_eq!(since, &etag("\"v2\""));
            changed(2780)
        };
        assert_eq!(check(&dir, &index(2778), t + hours(3 * WEEK + 3), asked), Ok(Refreshed::Available(2780)));
        let bare = |since: &Validators| {
            assert!(since.is_empty(), "{since:?}");
            changed(2780)
        };
        assert_eq!(check(&dir, &index(2780), t + hours(4 * WEEK + 4), bare), Ok(Refreshed::UpToDate));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The validators are kept with the last check in the menus folder (atomic write); a
    /// file from before them is still read, and one that can't be is a check to make.
    #[test]
    fn the_last_check_keeps_the_validators() {
        let dir = scratch("validators");
        let t = UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let list = |_: &Validators| Ok(CachesJson::Changed { json: caches(2778), validators: etag("W/\"v1\"") });
        assert_eq!(check(&dir, &index(2777), t, list), Ok(Refreshed::Available(2778)));
        let text = std::fs::read_to_string(dir.join(CHECKED_FILE)).unwrap();
        assert_eq!(text, "1800000000 2778\netag W/\"v1\"\nlast-modified Wed, 16 Dec 2026 11:45:05 GMT\n");
        // Before validators: the time and id only.
        std::fs::write(dir.join(CHECKED_FILE), "1800000000 2777\n").unwrap();
        let old = last_check(&dir).unwrap();
        assert_eq!((old.newest, old.validators), (2777, Validators::default()));
        std::fs::write(dir.join(CHECKED_FILE), "1800000000 2777\nbogus\n").unwrap();
        assert!(last_check(&dir).is_none(), "not understood");
        // A 304 to a first check (no last finding to keep) is a failed check.
        let dir2 = scratch("validators-first");
        let e = check(&dir2, &index(2777), t, |_: &Validators| Ok(CachesJson::NotModified)).unwrap_err();
        assert!(e.at_check && e.message.starts_with("Could not check for a newer cache"), "{e:?}");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&dir2);
    }

    /// "Refresh menus" always gets the whole list (it builds from it) and keeps its
    /// validators for the next check.
    #[test]
    fn rebuild_keeps_the_lists_validators() {
        let dir = scratch("rebuild-validators");
        let now = SystemTime::now();
        let list = |since: &Validators| {
            assert!(since.is_empty(), "a rebuild asks for the whole list: {since:?}");
            Ok(CachesJson::Changed { json: caches(2778), validators: etag("\"v1\"") })
        };
        assert_eq!(rebuild(&dir, now, None, list, |_| Ok(index(2778))), Ok(Refreshed::Built(index(2778))));
        assert_eq!(last_check(&dir).unwrap().validators, etag("\"v1\""));
        let e = rebuild(&dir, now, None, |_: &Validators| Ok(CachesJson::NotModified), |_| unreachable!()).unwrap_err();
        assert!(e.at_check, "{e:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rebuild_builds_saves_and_counts_as_a_check() {
        let dir = scratch("rebuild");
        let now = SystemTime::now();
        let r = rebuild(&dir, now, None, |_: &Validators| changed(2778), |json| {
            assert!(json.contains("2778"), "built from the list just fetched");
            Ok(index(2778))
        });
        assert_eq!(r, Ok(Refreshed::Built(index(2778))));
        assert_eq!(osrs_menus::load_index(&dir), Some(index(2778)));
        let never = |_: &Validators| -> Result<CachesJson, MenuError> { panic!("checked again") };
        assert_eq!(check(&dir, &index(2778), now + hours(2), never), Ok(Refreshed::UpToDate));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn label(name: &str) -> osrs_menus::MapLabel {
        osrs_menus::MapLabel { name: name.into(), x: 3200, y: 3200, plane: 0, size: 0 }
    }

    /// A Refresh whose place names couldn't be read keeps those of the menus in use, when
    /// they are of the same cache; else it says so in Results.
    #[test]
    fn rebuild_keeps_place_names_of_the_same_cache() {
        let dir = scratch("keep-labels");
        let now = SystemTime::now();
        let saved = index(2778).with_labels(Some(vec![label("Testville")]));
        let r = rebuild(&dir, now, Some(&saved), |_: &Validators| changed(2778), |_| Ok(index(2778)));
        assert_eq!(r, Ok(Refreshed::Built(saved.clone())), "the names kept");
        assert_eq!(osrs_menus::load_index(&dir), Some(saved.clone()), "and saved with them");
        let job = MenusJob { forced: true, result: r };
        assert!(report(&job, true).unwrap().1.lines.iter().all(|l| l.text != NO_PLACE_NAMES));
        // Names read afresh are the new build's own.
        let fresh = index(2778).with_labels(Some(vec![label("Testford")]));
        let r = rebuild(&dir, now, Some(&saved), |_: &Validators| changed(2778), |_| Ok(fresh.clone()));
        assert_eq!(r, Ok(Refreshed::Built(fresh)));
        // Another cache's names aren't kept (its map may differ): Results says so.
        let r = rebuild(&dir, now, Some(&saved), |_: &Validators| changed(2779), |_| Ok(index(2779)));
        assert_eq!(r, Ok(Refreshed::Built(index(2779))));
        let job = MenusJob { forced: true, result: r };
        let (_, rep) = report(&job, true).unwrap();
        assert_eq!((rep.lines.last().map(|l| l.text.as_str()), rep.failures), (Some(NO_PLACE_NAMES), 0));
        // A build with an empty list has none: the saved names are kept, else it's said.
        let empty = index(2778).with_labels(Some(Vec::new()));
        let r = rebuild(&dir, now, Some(&saved), |_: &Validators| changed(2778), |_| Ok(empty.clone()));
        assert_eq!(r, Ok(Refreshed::Built(saved.clone())), "an empty list doesn't replace the names");
        let r = rebuild(&dir, now, None, |_: &Validators| changed(2778), |_| Ok(empty.clone()));
        let (_, rep) = report(&MenusJob { forced: true, result: r }, true).unwrap();
        assert_eq!(rep.lines.last().map(|l| l.text.as_str()), Some(NO_PLACE_NAMES));
        // Nothing saved had names: said too.
        let r = rebuild(&dir, now, Some(&index(2778)), |_: &Validators| changed(2778), |_| Ok(index(2778)));
        assert_eq!(r, Ok(Refreshed::Built(index(2778))));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_rebuild_keeps_the_saved_index() {
        let dir = scratch("failed");
        save_index(&dir, &index(2777)).unwrap();
        let before = std::fs::read(dir.join("menus.json")).unwrap();
        let now = SystemTime::now();
        let e = rebuild(&dir, now, None, |_: &Validators| Err(MenuError::Http("archive.openrs2.org: timed out".into())), |_| unreachable!()).unwrap_err();
        assert!(e.at_check);
        let e = e.message;
        assert!(e.starts_with("Could not check for a newer cache") && e.contains("timed out"), "{e}");
        let e = rebuild(&dir, now, None, |_: &Validators| changed(2778), |_| Err(MenuError::Format("item 3 is truncated".into()))).unwrap_err().message;
        assert!(e.starts_with("Could not build the menus") && e.contains("item 3"), "{e}");
        assert_eq!(std::fs::read(dir.join("menus.json")).unwrap(), before, "file untouched");
        // A save that fails (the atomic write's temp path is a directory) is a failure too.
        std::fs::create_dir(dir.join("menus.json.osrs-tmp")).unwrap();
        let e = rebuild(&dir, now, None, |_: &Validators| changed(2778), |_| Ok(index(2778))).unwrap_err().message;
        assert!(e.starts_with("Could not save the menus"), "{e}");
        assert_eq!(std::fs::read(dir.join("menus.json")).unwrap(), before, "file untouched");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn status_and_results_lines() {
        assert_eq!(status(None), "Game menus not built yet; Build makes them (until then, options come from the swap file)");
        assert_eq!(status(Some(&index(2778))), "Game menus from cache 2778 (build 243): 1\u{a0}item, 1\u{a0}NPC");
        let built = MenusJob { forced: false, result: Ok(Refreshed::Built(index(2778))) };
        let (title, rep) = report(&built, true).unwrap();
        assert_eq!(title, "Update menus");
        assert_eq!(rep.failures, 0);
        assert_eq!(rep.lines[0].text, "Built the game menus from cache 2778 (build 243): 1\u{a0}item, 1\u{a0}NPC");
        assert!(report(&MenusJob { forced: false, result: Ok(Refreshed::UpToDate) }, true).is_none(), "quiet");
        assert!(report(&MenusJob { forced: false, result: Ok(Refreshed::Available(2779)) }, true).is_none(), "offered, not reported");
        assert_eq!(offer(2779), "Newer game menus are out (cache 2779). Updating downloads a few MB.");
        let failed = MenusJob { forced: true, result: Err(Failed::other("Could not build the menus: boom".into())) };
        let (title, rep) = report(&failed, true).unwrap();
        assert_eq!(title, "Refresh menus");
        assert_eq!(rep.failures, 1);
        assert!(!rep.lines[0].ok && rep.lines[0].text.contains("boom"));
        assert_eq!(rep.lines[1].text, "The current menus are kept; Refresh menus tries again.");
        let (_, rep) = report(&failed, false).unwrap();
        assert_eq!(rep.lines[1].text, "No game menus yet (options come from the swap file); Refresh menus tries again.");
    }

    #[test]
    fn failed_start_up_check_is_quiet_only_with_saved_menus() {
        let check = Failed { at_check: true, message: "Could not check for a newer cache: offline".into() };
        let quiet = MenusJob { forced: false, result: Err(check.clone()) };
        assert!(report(&quiet, true).is_none(), "start-up, menus saved: no Results entry");
        assert!(unchecked(&quiet, true));
        assert_eq!(report(&quiet, false).unwrap().1.failures, 1, "no menus: reported");
        assert!(!unchecked(&quiet, false));
        let forced = MenusJob { forced: true, result: Err(check) };
        assert_eq!(report(&forced, true).unwrap().1.failures, 1, "Refresh menus: reported");
        let build = MenusJob { forced: false, result: Err(Failed { at_check: false, message: "Could not build the menus: x".into() }) };
        assert_eq!(report(&build, true).unwrap().1.failures, 1, "a failed build: reported");
        assert!(!unchecked(&build, true));
    }
}
