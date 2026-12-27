//! The check: the newest release's tag from GitHub's answer, when to ask again, and the
//! little that is kept between runs (`state.txt` in [`super::dir_for`]).

use std::io;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::version::Version;

/// GitHub's answer about the newest release (drafts and pre-releases are never it).
pub(crate) const LATEST_URL: &str = "https://api.github.com/repos/Extreme-Hunt/bankstander/releases/latest";
/// The page Download opens: always this one, never a URL from an answer.
#[allow(dead_code)] // Download (task 1.8 of the updater plan)
pub(crate) const RELEASE_PAGE: &str = "https://github.com/Extreme-Hunt/bankstander/releases/latest";
/// The most of [`LATEST_URL`]'s answer that is read (it is a few KiB).
pub(crate) const MAX_LATEST: u64 = 1 << 20;
/// The next check, a day after one that worked.
pub(crate) const AFTER_SUCCESS: Duration = Duration::from_secs(24 * 60 * 60);
/// ... five minutes after one that failed (this run only).
pub(crate) const AFTER_FAILURE: Duration = Duration::from_secs(5 * 60);
/// ... an hour after GitHub refused (403, 429: a rate limit), so as not to keep it limited.
pub(crate) const AFTER_REFUSED: Duration = Duration::from_secs(60 * 60);

/// Why a check found no version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CheckError {
    /// No answer: offline, a timeout, a broken connection.
    Offline(String),
    /// GitHub refused with this status (403 or 429).
    Refused(u16),
    /// An answer, but not one naming a release `vX.Y.Z`.
    Answer(String),
}

impl CheckError {
    /// Why, for Settings ("Couldn't check: …"): the kind of failure only, never the
    /// underlying error's text (a network error may name the URL).
    #[allow(dead_code)] // Settings and the banner (task 1.9 of the updater plan)
    pub(crate) fn reason(&self) -> &'static str {
        match self {
            CheckError::Offline(_) => "offline",
            CheckError::Refused(_) => "GitHub refused for now; trying again in an hour",
            CheckError::Answer(_) => "GitHub's answer had no version",
        }
    }

    /// Why, for the log: the kind of failure and GitHub's status, nothing else.
    pub(crate) fn for_log(&self) -> String {
        match self {
            CheckError::Offline(_) => "offline".into(),
            CheckError::Refused(code) => format!("GitHub refused ({code})"),
            CheckError::Answer(_) => "no version in the answer".into(),
        }
    }
}

/// The version in GitHub's answer about the newest release: its `tag_name`, exactly
/// `vX.Y.Z`. Nothing else in the answer is read.
pub(crate) fn parse_latest(body: &[u8]) -> Result<Version, CheckError> {
    let answer: serde_json::Value = serde_json::from_slice(body).map_err(|_| CheckError::Answer("not GitHub's JSON".into()))?;
    let tag = answer.get("tag_name").and_then(serde_json::Value::as_str).ok_or_else(|| CheckError::Answer("no release tag".into()))?;
    Version::from_tag(tag).ok_or_else(|| CheckError::Answer("the release tag isn't vX.Y.Z".into()))
}

/// How long to wait after `e` before checking again.
pub(crate) fn retry_after(e: &CheckError) -> Duration {
    match e {
        CheckError::Refused(_) => AFTER_REFUSED,
        CheckError::Offline(_) | CheckError::Answer(_) => AFTER_FAILURE,
    }
}

/// What is kept between runs: when a check last worked, the version it found, and the
/// version whose banner was closed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct State {
    pub checked: Option<SystemTime>,
    pub latest: Option<Version>,
    pub closed: Option<Version>,
}

impl State {
    /// `key=value` lines (`checked=<unix secs>`, `latest=<X.Y.Z>`, `closed=<X.Y.Z>`); a line
    /// that isn't one of them, or whose value doesn't read, is skipped.
    pub(crate) fn parse(text: &str) -> State {
        let mut s = State::default();
        for line in text.lines() {
            let Some((key, value)) = line.trim_end_matches('\r').split_once('=') else { continue };
            match key {
                "checked" => {
                    if let Ok(secs) = value.parse::<u64>() {
                        s.checked = UNIX_EPOCH.checked_add(Duration::from_secs(secs));
                    }
                }
                "latest" => s.latest = Version::parse(value).or(s.latest),
                "closed" => s.closed = Version::parse(value).or(s.closed),
                _ => {}
            }
        }
        s
    }

    /// The lines [`State::parse`] reads, for the values that are set.
    pub(crate) fn render(&self) -> String {
        let mut out = String::new();
        if let Some(secs) = self.checked.and_then(|t| t.duration_since(UNIX_EPOCH).ok()) {
            out += &format!("checked={}\n", secs.as_secs());
        }
        if let Some(v) = self.latest {
            out += &format!("latest={v}\n");
        }
        if let Some(v) = self.closed {
            out += &format!("closed={v}\n");
        }
        out
    }
}

/// The state file in `dir`.
fn state_path(dir: &Path) -> std::path::PathBuf {
    dir.join("state.txt")
}

/// The state kept in `dir`; none when it is missing or can't be read.
pub(crate) fn load(dir: &Path) -> State {
    std::fs::read_to_string(state_path(dir)).map(|text| State::parse(&text)).unwrap_or_default()
}

/// Keeps `s` in `dir` (made if missing), whole or not at all: a temporary file renamed over
/// the old one.
pub(crate) fn store(dir: &Path, s: &State) -> io::Result<()> {
    osrs_sync::write_atomic(&state_path(dir), s.render().as_bytes())
}

/// How long until the next check is due (`ZERO`: now): a day after the last check that
/// worked, or at once without one or when it is in the future (the clock was set back);
/// and not before the end of a wait after a failure in this run: `failed` is that end and the
/// wait's length ([`retry_after`]), the most that is left of it when the clock was set back.
pub(crate) fn next_check(s: &State, failed: Option<(SystemTime, Duration)>, now: SystemTime) -> Duration {
    let daily = match s.checked.map(|t| now.duration_since(t)) {
        Some(Ok(since)) => AFTER_SUCCESS.saturating_sub(since),
        None | Some(Err(_)) => Duration::ZERO,
    };
    let failed = failed.and_then(|(until, wait)| until.duration_since(now).ok().map(|left| left.min(wait))).unwrap_or(Duration::ZERO);
    daily.max(failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap()
    }

    #[test]
    fn latest_reads_only_tag_name() {
        let body = br#"{"tag_name":"v9.9.9","name":"x","assets":[{"browser_download_url":"https://example.com/a"}]}"#;
        assert_eq!(parse_latest(body), Ok(v("9.9.9")));
        for bad in [
            &b"<!DOCTYPE html><html><body>Not here</body></html>"[..],
            br#"{"message":"API rate limit exceeded"}"#,
            br#"{"tag_name":7}"#,
            br#"{}"#,
            br#"{"tag_name":"0.1.7"}"#,
            br#"{"tag_name":"v0.1.7-beta"}"#,
            br#"["v1.2.3"]"#,
            br#""v1.2.3""#,
            b"",
            b"\xff\xfe",
        ] {
            assert!(matches!(parse_latest(bad), Err(CheckError::Answer(_))), "{}", String::from_utf8_lossy(bad));
        }
    }

    /// What Settings and the log say of a failure is the kind of failure, never the
    /// underlying error's text, which may hold a URL.
    #[test]
    fn a_url_in_the_error_never_shows() {
        let offline = CheckError::Offline(format!("io: Connection refused for {LATEST_URL}?x=1 at C:\\Users\\me"));
        assert_eq!(offline.reason(), "offline");
        assert_eq!(offline.for_log(), "offline");
        assert_eq!(CheckError::Refused(403).reason(), "GitHub refused for now; trying again in an hour");
        assert_eq!(CheckError::Refused(403).for_log(), "GitHub refused (403)");
        let answer = CheckError::Answer(format!("see {RELEASE_PAGE}"));
        assert_eq!(answer.reason(), "GitHub's answer had no version");
        assert_eq!(answer.for_log(), "no version in the answer");
        for e in [offline, CheckError::Refused(429), answer] {
            for text in [e.reason().to_string(), e.for_log()] {
                assert!(!text.contains("http") && !text.contains("github.com") && !text.contains("Users"), "{text}");
            }
        }
    }

    #[test]
    fn refused_retries_in_an_hour_others_in_five_minutes() {
        assert_eq!(retry_after(&CheckError::Refused(403)), Duration::from_secs(3600));
        assert_eq!(retry_after(&CheckError::Refused(429)), Duration::from_secs(3600));
        assert_eq!(retry_after(&CheckError::Offline("timed out".into())), Duration::from_secs(300));
        assert_eq!(retry_after(&CheckError::Answer("no tag".into())), Duration::from_secs(300));
        assert_eq!(AFTER_SUCCESS, Duration::from_secs(86_400));
    }

    #[test]
    fn state_round_trips_and_keeps_going_past_junk() {
        let s = State { checked: Some(UNIX_EPOCH + Duration::from_secs(1_800_000_000)), latest: Some(v("0.2.0")), closed: Some(v("0.1.9")) };
        assert_eq!(s.render(), "checked=1800000000\nlatest=0.2.0\nclosed=0.1.9\n");
        assert_eq!(State::parse(&s.render()), s);
        assert_eq!(State::parse(""), State::default());
        assert_eq!(State::default().render(), "");
        let junk = "what\nchecked=soon\nlatest=v0.3.0\r\nclosed=0.1.9\r\n=\nother=1\nchecked=1800000000\n\u{0}\nlatest=0.2.0";
        assert_eq!(State::parse(junk), s);

        let dir = std::env::temp_dir().join("bankstander-update-tests").join(format!("state-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(load(&dir), State::default(), "missing");
        store(&dir.join("deeper"), &s).unwrap();
        assert_eq!(load(&dir.join("deeper")), s);
        assert_eq!(std::fs::read_dir(dir.join("deeper")).unwrap().count(), 1, "no temporary file left");
        std::fs::write(dir.join("deeper/state.txt"), b"\xff\xfe junk").unwrap();
        assert_eq!(load(&dir.join("deeper")), State::default(), "unreadable");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn now() -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(1_800_000_000)
    }

    fn checked_ago(secs: u64) -> State {
        State { checked: Some(now() - Duration::from_secs(secs)), ..State::default() }
    }

    #[test]
    fn check_is_due_a_day_after_success_and_at_once_without_one() {
        assert_eq!(next_check(&State::default(), None, now()), Duration::ZERO);
        assert_eq!(next_check(&checked_ago(3600), None, now()), Duration::from_secs(23 * 3600));
        assert_eq!(next_check(&checked_ago(0), None, now()), AFTER_SUCCESS);
        assert_eq!(next_check(&checked_ago(86_400), None, now()), Duration::ZERO);
        assert_eq!(next_check(&checked_ago(10 * 86_400), None, now()), Duration::ZERO);
    }

    #[test]
    fn check_waits_after_a_failure() {
        let in_5_min = Some((now() + AFTER_FAILURE, AFTER_FAILURE));
        assert_eq!(next_check(&State::default(), in_5_min, now()), AFTER_FAILURE);
        assert_eq!(next_check(&checked_ago(2 * 86_400), in_5_min, now()), AFTER_FAILURE);
        assert_eq!(next_check(&State::default(), Some((now() - AFTER_FAILURE, AFTER_FAILURE)), now()), Duration::ZERO, "the wait is over");
        // A failed manual check doesn't bring the daily one forward.
        assert_eq!(next_check(&checked_ago(3600), in_5_min, now()), Duration::from_secs(23 * 3600));
    }

    #[test]
    fn clock_set_back_makes_it_due() {
        let future = State { checked: Some(now() + Duration::from_secs(3600)), ..State::default() };
        assert_eq!(next_check(&future, None, now()), Duration::ZERO);
        let far = State { checked: Some(now() + Duration::from_secs(400 * 86_400)), ..State::default() };
        assert_eq!(next_check(&far, None, now()), Duration::ZERO);
    }

    #[test]
    fn a_clock_set_back_does_not_lengthen_the_wait_after_a_failure() {
        let day = Duration::from_secs(86_400);
        for wait in [AFTER_FAILURE, AFTER_REFUSED] {
            // Failed, then the clock was set back a day.
            assert_eq!(next_check(&State::default(), Some((now() + day + wait, wait)), now()), wait);
        }
    }
}
