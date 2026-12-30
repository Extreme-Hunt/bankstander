//! The updater's requests, behind [`Web`] so that tests answer them ([`FakeWeb`], a local
//! server) and never go online, and `App::styled` gets [`Offline`].

use std::io::Write;
use std::time::Duration;

use super::check::{self, CheckError};
use super::version::Version;

/// Names the app, its version and the project's public repository, and nothing else; with
/// ureq's own headers (host, accept, accept-encoding) it is all a request says.
pub(crate) const USER_AGENT: &str = concat!("Bankstander/", env!("CARGO_PKG_VERSION"), " (+https://github.com/Extreme-Hunt/bankstander)");

/// Why a request got no body.
#[derive(Debug)]
pub(crate) enum NetError {
    /// No answer: offline, a timeout, a broken connection, a refused URL.
    Offline(String),
    /// An answer with this HTTP status, not 2xx (a redirect not followed is one too).
    Status(u16),
    /// The body is larger than the cap: its Content-Length, or what was read past the cap.
    #[allow(dead_code)] // the size is read by phase 2's downloads (docs/plans/2026-12-27-updater.md)
    TooBig(u64),
    /// Writing the body where it goes failed.
    Write(std::io::Error),
}

pub(crate) trait Web: Send + Sync {
    /// The body of `url` into `to`, at most `cap` bytes; `progress(bytes so far)`. Redirects only if `follow`.
    fn get(&self, url: &str, cap: u64, follow: bool, to: &mut dyn Write, progress: &dyn Fn(u64)) -> Result<u64, NetError>;

    /// No network at all ([`Offline`]): nothing is asked by itself, so an app without
    /// one (every UI test) starts no check and asks for no repaint.
    fn is_offline(&self) -> bool {
        false
    }
}

/// The real client: https only, 15 s for the name lookup and 15 s to connect, 30 s per
/// read, rustls with *ring* (as osrs-items). `agent` follows redirects (downloads), each
/// given [`download_deadline`] in all; `plain` follows none (the check) and gives up after
/// [`CHECK_TIMEOUT`] in all, so that an answer trickling in can't hold either.
pub(crate) struct HttpWeb {
    agent: ureq::Agent,
    plain: ureq::Agent,
    /// The least a download is given in all ([`DOWNLOAD_FLOOR`]; tests shorten it).
    floor: Duration,
}

/// The most one check takes, from the name's lookup to the answer's last byte.
const CHECK_TIMEOUT: Duration = Duration::from_secs(60);

/// The least a download is given in all, however small its cap.
const DOWNLOAD_FLOOR: Duration = Duration::from_secs(600);

/// The slowest line a download is waited for, in bytes a second (32 KiB/s, about 256
/// kbit/s): its deadline is its cap at this rate.
const MIN_RATE: u64 = 32 << 10;

/// The most a download of at most `cap` bytes takes in all, from the name's lookup to the
/// last byte: `cap` at [`MIN_RATE`], never less than `floor`. A large file on a slow line
/// gets its time; a server that trickles bytes can't hold it until the app closes.
fn download_deadline(floor: Duration, cap: u64) -> Duration {
    floor.max(Duration::from_secs(cap / MIN_RATE))
}

impl HttpWeb {
    pub(crate) fn new() -> HttpWeb {
        HttpWeb::with(true)
    }

    /// Plain http too, to talk to a local server in tests.
    #[cfg(test)]
    fn for_local_tests() -> HttpWeb {
        HttpWeb::with(false)
    }

    fn with(https_only: bool) -> HttpWeb {
        HttpWeb { agent: agent(https_only, true, None), plain: agent(https_only, false, Some(CHECK_TIMEOUT)), floor: DOWNLOAD_FLOOR }
    }
}

impl Web for HttpWeb {
    fn get(&self, url: &str, cap: u64, follow: bool, to: &mut dyn Write, progress: &dyn Fn(u64)) -> Result<u64, NetError> {
        let resp = if follow { self.agent.get(url).config().timeout_global(Some(download_deadline(self.floor, cap))).build().call() } else { self.plain.get(url).call() };
        let resp = resp.map_err(|e| NetError::Offline(e.to_string()))?;
        let status = resp.status().as_u16();
        if !(200..300).contains(&status) {
            return Err(NetError::Status(status));
        }
        if let Some(len) = resp.body().content_length().filter(|&len| len > cap) {
            return Err(NetError::TooBig(len));
        }
        let mut body = std::io::Read::take(resp.into_body().into_reader(), cap + 1);
        let mut buf = [0; 64 << 10];
        let mut total = 0;
        loop {
            let n = match std::io::Read::read(&mut body, &mut buf) {
                Ok(0) => return Ok(total),
                Ok(n) => n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(NetError::Offline(e.to_string())),
            };
            total += n as u64;
            if total > cap {
                return Err(NetError::TooBig(total));
            }
            to.write_all(&buf[..n]).map_err(NetError::Write)?;
            progress(total);
        }
    }
}

/// A client as osrs-items' (https only but in tests, its timeouts, rustls with *ring*), that
/// follows redirects or not, gives a whole request at most `overall` (unless the request
/// sets its own), and hands every status back rather than as an error.
fn agent(https_only: bool, follow: bool, overall: Option<Duration>) -> ureq::Agent {
    ureq::Agent::config_builder()
        .https_only(https_only)
        .timeout_global(overall)
        // The name lookup has a bound of its own: the connect timeout starts after it.
        .timeout_resolve(Some(Duration::from_secs(15)))
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_per_read(Some(Duration::from_secs(30)))
        .user_agent(USER_AGENT)
        .http_status_as_error(false)
        .max_redirects(if follow { 10 } else { 0 })
        .tls_config(ureq::tls::TlsConfig::builder().provider(ureq::tls::TlsProvider::Rustls).unversioned_rustls_crypto_provider(ring()).build())
        .build()
        .new_agent()
}

/// rustls's *ring* backend, as osrs-items uses (no C build for Android); classical TLS is
/// enough for a public answer, and what is installed is checked against the signed list.
#[allow(deprecated)]
fn ring() -> std::sync::Arc<rustls::crypto::CryptoProvider> {
    std::sync::Arc::new(rustls::crypto::ring::default_provider())
}

/// No network: every request is [`NetError::Offline`]. What `App::styled` (every UI test)
/// gets, so that no test goes online.
pub(crate) struct Offline;

impl Web for Offline {
    fn get(&self, _: &str, _: u64, _: bool, _: &mut dyn Write, _: &dyn Fn(u64)) -> Result<u64, NetError> {
        Err(NetError::Offline("no network in this build".into()))
    }

    fn is_offline(&self) -> bool {
        true
    }
}

/// The body of `url`, at most `cap` bytes.
pub(crate) fn get_vec(web: &dyn Web, url: &str, cap: u64, follow: bool) -> Result<Vec<u8>, NetError> {
    let mut body = Vec::new();
    web.get(url, cap, follow, &mut body, &|_| {})?;
    Ok(body)
}

/// The newest release's version, from [`check::LATEST_URL`]: no redirect, at most
/// [`check::MAX_LATEST`]; a 403 or 429 is GitHub refusing.
pub(crate) fn fetch_latest(web: &dyn Web) -> Result<Version, CheckError> {
    fetch_latest_from(web, check::LATEST_URL)
}

fn fetch_latest_from(web: &dyn Web, url: &str) -> Result<Version, CheckError> {
    let body = get_vec(web, url, check::MAX_LATEST, false).map_err(|e| match e {
        NetError::Status(code @ (403 | 429)) => CheckError::Refused(code),
        NetError::Status(code) => CheckError::Answer(format!("GitHub answered HTTP {code}")),
        NetError::TooBig(_) => CheckError::Answer("GitHub's answer is larger than 1 MiB".into()),
        NetError::Offline(e) => CheckError::Offline(e),
        NetError::Write(e) => CheckError::Offline(e.to_string()),
    })?;
    check::parse_latest(&body)
}

/// Answers from a table, and keeps the URLs asked for; a URL not in it is offline.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct FakeWeb {
    answers: std::sync::Mutex<std::collections::HashMap<String, Result<Vec<u8>, u16>>>,
    pub(crate) calls: std::sync::Mutex<Vec<String>>,
}

#[cfg(test)]
impl FakeWeb {
    /// `url` answers `body`, or the HTTP status `Err(code)`.
    pub(crate) fn answer(&self, url: &str, answer: Result<Vec<u8>, u16>) {
        self.answers.lock().unwrap().insert(url.to_owned(), answer);
    }
}

#[cfg(test)]
impl Web for FakeWeb {
    fn get(&self, url: &str, cap: u64, _follow: bool, to: &mut dyn Write, progress: &dyn Fn(u64)) -> Result<u64, NetError> {
        self.calls.lock().unwrap().push(url.to_owned());
        match self.answers.lock().unwrap().get(url) {
            None => Err(NetError::Offline("no answer for this URL".into())),
            Some(Err(code)) => Err(NetError::Status(*code)),
            Some(Ok(body)) if body.len() as u64 > cap => Err(NetError::TooBig(body.len() as u64)),
            Some(Ok(body)) => {
                to.write_all(body).map_err(NetError::Write)?;
                progress(body.len() as u64);
                Ok(body.len() as u64)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;

    /// A local server that takes one request, keeps its request line and header lines, and
    /// answers `response` (then closes the connection).
    fn serve_once(response: &'static [u8]) -> (u16, std::thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (s, _) = listener.accept().unwrap();
            let mut r = BufReader::new(s.try_clone().unwrap());
            let mut lines = Vec::new();
            let mut line = String::new();
            while r.read_line(&mut line).unwrap() > 0 && line != "\r\n" {
                lines.push(line.trim_end().to_owned());
                line.clear();
            }
            let _ = (&s).write_all(response);
            let _ = s.shutdown(std::net::Shutdown::Write);
            lines
        });
        (port, server)
    }

    fn local_latest(port: u16) -> String {
        let path = check::LATEST_URL.strip_prefix("https://api.github.com").unwrap();
        format!("http://127.0.0.1:{port}{path}")
    }

    /// The check asks GitHub's API for the newest release, saying only who it is.
    #[test]
    fn the_check_sends_only_the_user_agent_and_ureq_defaults() {
        assert_eq!(USER_AGENT, format!("Bankstander/{} (+https://github.com/Extreme-Hunt/bankstander)", env!("CARGO_PKG_VERSION")));
        let (port, server) = serve_once(b"HTTP/1.1 200 OK\r\nContent-Length: 21\r\n\r\n{\"tag_name\":\"v9.9.9\"}");
        let got = fetch_latest_from(&HttpWeb::for_local_tests(), &local_latest(port));
        assert_eq!(got, Ok(Version::parse("9.9.9").unwrap()));
        let lines = server.join().unwrap();
        assert_eq!(lines[0], "GET /repos/Extreme-Hunt/bankstander/releases/latest HTTP/1.1");
        let mut agent = None;
        for header in &lines[1..] {
            let (name, value) = header.split_once(':').unwrap();
            let name = name.to_ascii_lowercase();
            assert!(["host", "user-agent", "accept", "accept-encoding"].contains(&name.as_str()), "{header}");
            if name == "user-agent" {
                agent = Some(value.trim().to_owned());
            }
        }
        assert_eq!(agent.as_deref(), Some(USER_AGENT));
    }

    /// Every step of a request has a bound: the name lookup its own (the connect timeout
    /// starts after it), the connect, each read; the check a minute in all, a download as
    /// long as its cap takes at [`MIN_RATE`], never less than [`DOWNLOAD_FLOOR`].
    #[test]
    fn every_step_of_a_request_has_a_bound() {
        let web = HttpWeb::new();
        for agent in [&web.plain, &web.agent] {
            let config = agent.config();
            assert_eq!(config.timeouts().resolve, Some(Duration::from_secs(15)));
            assert_eq!(config.timeouts().connect, Some(Duration::from_secs(15)));
            assert_eq!(config.timeout_per_read(), Some(Duration::from_secs(30)));
        }
        assert_eq!(web.plain.config().timeouts().global, Some(Duration::from_secs(60)));
        assert_eq!(download_deadline(DOWNLOAD_FLOOR, 1 << 20), Duration::from_secs(600));
        assert_eq!(download_deadline(DOWNLOAD_FLOOR, 300 << 20), Duration::from_secs(9600), "300 MiB at 32 KiB/s");
    }

    /// A download fed a byte at a time, each well within the read timeout, gives up at its
    /// deadline rather than being held until the app closes.
    #[test]
    fn a_trickling_download_gives_up_at_its_deadline() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\n");
            // Gives up after 10 s, so a missing deadline fails the test rather than hangs it.
            for _ in 0..50 {
                std::thread::sleep(Duration::from_millis(200));
                if s.write_all(b"x").is_err() {
                    return;
                }
            }
        });
        let web = HttpWeb { floor: Duration::from_secs(1), ..HttpWeb::for_local_tests() };
        let t = std::time::Instant::now();
        let r = get_vec(&web, &format!("http://127.0.0.1:{port}/"), 1000, true);
        assert!(matches!(r, Err(NetError::Offline(_))), "{r:?}");
        assert!(t.elapsed() < Duration::from_secs(5), "took {:?}", t.elapsed());
    }

    /// The real client refuses plain http before connecting.
    #[test]
    fn the_client_is_https_only() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let r = get_vec(&HttpWeb::new(), &format!("http://127.0.0.1:{port}/"), 10, false);
        assert!(matches!(r, Err(NetError::Offline(_))), "{r:?}");
        assert!(listener.accept().is_err(), "it connected over plain http");
    }

    #[test]
    fn a_body_over_the_cap_is_refused() {
        let web = HttpWeb::for_local_tests();
        // Content-Length says so: refused before reading, nothing written.
        let (port, server) = serve_once(b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\n\r\n01234567890");
        let mut to = Vec::new();
        let r = web.get(&format!("http://127.0.0.1:{port}/"), 10, false, &mut to, &|_| {});
        assert!(matches!(r, Err(NetError::TooBig(11))), "{r:?}");
        assert!(to.is_empty());
        server.join().unwrap();
        // No Content-Length: refused once a byte past the cap comes.
        let (port, server) = serve_once(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n01234567890");
        let r = get_vec(&web, &format!("http://127.0.0.1:{port}/"), 10, false);
        assert!(matches!(r, Err(NetError::TooBig(11))), "{r:?}");
        server.join().unwrap();
        // Exactly the cap is fine, and progress counts it.
        let (port, server) = serve_once(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n0123456789");
        let seen = std::sync::Mutex::new(0);
        let mut to = Vec::new();
        let r = web.get(&format!("http://127.0.0.1:{port}/"), 10, false, &mut to, &|n| *seen.lock().unwrap() = n);
        assert_eq!(r.unwrap(), 10);
        assert_eq!(to, b"0123456789");
        assert_eq!(*seen.lock().unwrap(), 10);
        server.join().unwrap();
        // The check's own cap.
        let web = FakeWeb::default();
        web.answer(check::LATEST_URL, Ok(vec![b' '; check::MAX_LATEST as usize + 1]));
        assert!(matches!(fetch_latest(&web), Err(CheckError::Answer(_))));
    }

    #[test]
    fn the_check_follows_no_redirect() {
        let elsewhere = TcpListener::bind("127.0.0.1:0").unwrap();
        elsewhere.set_nonblocking(true).unwrap();
        let to = elsewhere.local_addr().unwrap().port();
        let response: &'static [u8] =
            format!("HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{to}/x\r\nContent-Length: 0\r\n\r\n").into_bytes().leak();
        let (port, server) = serve_once(response);
        let r = fetch_latest_from(&HttpWeb::for_local_tests(), &local_latest(port));
        assert!(matches!(&r, Err(CheckError::Answer(e)) if e.contains("302")), "{r:?}");
        server.join().unwrap();
        assert!(elsewhere.accept().is_err(), "it followed the redirect");
        // Where `follow` is asked for, it does follow.
        let (port, server) = serve_once(response);
        let follower = std::thread::spawn(move || {
            elsewhere.set_nonblocking(false).unwrap();
            let (s, _) = elsewhere.accept().unwrap();
            let mut r = BufReader::new(s.try_clone().unwrap());
            let mut line = String::new();
            while r.read_line(&mut line).unwrap() > 0 && line != "\r\n" {
                line.clear();
            }
            let _ = (&s).write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
        });
        assert_eq!(get_vec(&HttpWeb::for_local_tests(), &format!("http://127.0.0.1:{port}/"), 10, true).unwrap(), b"ok");
        server.join().unwrap();
        follower.join().unwrap();
    }

    #[test]
    fn http_403_and_429_are_refused_other_statuses_are_answers_and_io_is_offline() {
        let web = FakeWeb::default();
        for (code, want) in [(403, Some(CheckError::Refused(403))), (429, Some(CheckError::Refused(429))), (404, None), (500, None), (304, None)] {
            web.answer(check::LATEST_URL, Err(code));
            let got = fetch_latest(&web);
            match want {
                Some(want) => assert_eq!(got, Err(want)),
                None => assert!(matches!(&got, Err(CheckError::Answer(e)) if e.contains(&code.to_string())), "{code}: {got:?}"),
            }
        }
        assert!(matches!(fetch_latest(&FakeWeb::default()), Err(CheckError::Offline(_))));
        assert!(matches!(fetch_latest(&Offline), Err(CheckError::Offline(_))));
        assert_eq!(*web.calls.lock().unwrap(), vec![check::LATEST_URL; 5]);
        // The real client: a status from a server, and a server that closes without answering.
        let (port, server) = serve_once(b"HTTP/1.1 429 Too Many Requests\r\nContent-Length: 0\r\n\r\n");
        assert_eq!(fetch_latest_from(&HttpWeb::for_local_tests(), &local_latest(port)), Err(CheckError::Refused(429)));
        server.join().unwrap();
        let (port, server) = serve_once(b"");
        let r = fetch_latest_from(&HttpWeb::for_local_tests(), &local_latest(port));
        assert!(matches!(r, Err(CheckError::Offline(_))), "{r:?}");
        server.join().unwrap();
        let closed = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let r = fetch_latest_from(&HttpWeb::for_local_tests(), &local_latest(closed));
        assert!(matches!(r, Err(CheckError::Offline(_))), "{r:?}");
    }

    /// Every answer from GitHub waits an hour, whatever its status or body; only no answer
    /// is tried again in five minutes.
    #[test]
    fn any_answer_waits_an_hour_and_no_answer_five_minutes() {
        let web = FakeWeb::default();
        let wait = |web: &FakeWeb| check::retry_after(&fetch_latest(web).unwrap_err());
        assert_eq!(wait(&web), check::AFTER_FAILURE, "offline");
        for answer in [Err(302), Err(403), Err(404), Err(429), Err(500), Err(503), Ok(b"<html>".to_vec()), Ok(vec![b' '; check::MAX_LATEST as usize + 1])] {
            let what = answer.as_ref().map(Vec::len).map_err(|&c| c);
            web.answer(check::LATEST_URL, answer);
            assert_eq!(wait(&web), check::AFTER_REFUSED, "{what:?}");
        }
    }

    /// What is left of this address's GitHub requests (asking it counts against none).
    const RATE_LIMIT_URL: &str = "https://api.github.com/rate_limit";

    /// The newest release's version, for the live test: GitHub's rate limit for asking
    /// without a token (60 an hour an address, and CI's runners share addresses) is not the
    /// app's fault, so a rate limit ([`rate_limited`]) is asked again once after `wait`, and
    /// if it is still there it is `None` (not checked). Any other failure is the test's.
    fn latest_unless_rate_limited(web: &dyn Web, wait: impl FnOnce()) -> Result<Option<Version>, CheckError> {
        match fetch_latest(web) {
            Err(CheckError::Refused(code)) if rate_limited(web, code) => wait(),
            other => return other.map(Some),
        }
        match fetch_latest(web) {
            Err(CheckError::Refused(code)) if rate_limited(web, code) => Ok(None),
            other => other.map(Some),
        }
    }

    /// Whether GitHub's refusal `code` is its rate limit: a 429 is; a 403 only while
    /// `/rate_limit` says no request is left (GitHub also answers 403 for what a client
    /// does wrong, a missing User-Agent say, which must fail the test).
    fn rate_limited(web: &dyn Web, code: u16) -> bool {
        code == 429
            || get_vec(web, RATE_LIMIT_URL, 64 * 1024, false)
                .ok()
                .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
                .and_then(|v| v.pointer("/resources/core/remaining").and_then(serde_json::Value::as_u64))
                == Some(0)
    }

    /// The live test's view of GitHub: a rate limit (a 429, or a 403 while
    /// `/rate_limit` says none are left) is asked again once after a wait, then is no
    /// answer at all (`None`); any other failure, a 403 with requests left included (a
    /// refusal the app caused), stays a failure (FD-1, round 5, and its review's Minor 3).
    #[test]
    fn the_live_test_waits_out_one_rate_limit_then_skips() {
        let web = FakeWeb::default();
        let waits = std::cell::Cell::new(0);
        let none_left = br#"{"resources":{"core":{"limit":60,"remaining":0,"reset":1}},"rate":{"limit":60,"remaining":0}}"#;
        let some_left = br#"{"resources":{"core":{"limit":60,"remaining":12,"reset":1}},"rate":{"limit":60,"remaining":12}}"#;
        web.answer(RATE_LIMIT_URL, Ok(none_left.to_vec()));
        for code in [403, 429] {
            web.answer(check::LATEST_URL, Err(code));
            waits.set(0);
            assert!(matches!(latest_unless_rate_limited(&web, || waits.set(waits.get() + 1)), Ok(None)), "{code}");
            assert_eq!(waits.get(), 1, "{code}: one wait, one more ask");
            // Let go by the second ask.
            let ok = || web.answer(check::LATEST_URL, Ok(br#"{"tag_name":"v9.9.9"}"#.to_vec()));
            web.answer(check::LATEST_URL, Err(code));
            assert_eq!(latest_unless_rate_limited(&web, ok).unwrap(), Some(Version::parse("9.9.9").unwrap()), "{code}");
        }
        // A 403 with requests left, or with /rate_limit not answering: GitHub refused for
        // another reason, a failure at once.
        for limit in [Ok(some_left.to_vec()), Err(500)] {
            web.answer(RATE_LIMIT_URL, limit);
            web.answer(check::LATEST_URL, Err(403));
            assert!(matches!(latest_unless_rate_limited(&web, || panic!("no wait")), Err(CheckError::Refused(403))));
        }
        // Still a 429, but now with requests left: the second ask's 403 is a failure.
        web.answer(RATE_LIMIT_URL, Ok(none_left.to_vec()));
        web.answer(check::LATEST_URL, Err(403));
        let some = || web.answer(RATE_LIMIT_URL, Ok(some_left.to_vec()));
        assert!(matches!(latest_unless_rate_limited(&web, some), Err(CheckError::Refused(403))));
        for code in [404, 500] {
            web.answer(check::LATEST_URL, Err(code));
            waits.set(0);
            assert!(matches!(latest_unless_rate_limited(&web, || waits.set(waits.get() + 1)), Err(CheckError::Answer(_) | CheckError::Refused(_))), "{code}");
            assert_eq!(waits.get(), 0, "{code}: no wait");
        }
        web.answer(check::LATEST_URL, Ok(b"<html>".to_vec()));
        assert!(latest_unless_rate_limited(&web, || panic!("no wait")).is_err());
    }

    #[test]
    #[ignore = "downloads from api.github.com"]
    fn live_github_latest_tag_parses() {
        let Some(v) = latest_unless_rate_limited(&HttpWeb::new(), || std::thread::sleep(Duration::from_secs(60))).unwrap() else {
            // Straight to stdout, past the test's capture, as an annotation on the run.
            let _ = std::io::stdout().write_all(b"\n::warning::GitHub rate-limited this runner's address twice; the update check was not exercised\n");
            return;
        };
        assert!(v >= Version::parse("0.1.0").unwrap(), "{v}");
    }
}
