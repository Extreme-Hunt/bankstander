//! The updater in the app (task 1.9 of `docs/plans/2026-12-27-updater.md`): the banner in
//! the top bar when a newer version is out, and Settings › Updates. Driven headless with
//! egui_kittest; every answer comes from a `FakeWeb`, so nothing goes online, and Download
//! never opens a browser (`App::styled`'s opener only refuses).

use super::*;
use crate::update::check::LATEST_URL;
use crate::update::net::FakeWeb;
use crate::update::version::Version;
use crate::update::Status;
use eframe::egui::accesskit::Role;
use std::sync::atomic::{AtomicUsize, Ordering};

const PHONE: egui::Vec2 = egui::Vec2::new(360.0, 800.0);
const DESKTOP: egui::Vec2 = egui::Vec2::new(1280.0, 800.0);
const HIDE: &str = "Hide until the next version";

/// This build's version with `x` added to its major number.
fn major(x: u32) -> Version {
    let this = Version::this().to_string();
    let major: u32 = this.split('.').next().unwrap().parse().unwrap();
    Version::parse(&format!("{}.0.0", major + x)).unwrap()
}

/// A network whose newest release is `v`.
fn web_with(v: Version) -> Arc<FakeWeb> {
    let web = Arc::new(FakeWeb::default());
    web.answer(LATEST_URL, Ok(format!(r#"{{"tag_name":"v{v}"}}"#).into_bytes()));
    web
}

/// The fixtures' app at `size`, asking `web`.
fn app_on(tag: &str, size: egui::Vec2, web: Arc<FakeWeb>) -> AppHarness {
    let mut h = harness(tag, size);
    h.state_mut().as_mut().unwrap().set_update_web_for_test(web);
    h
}

/// The banner's text for `v`.
fn banner_text(v: Version) -> String {
    format!("Bankstander {v} is out.")
}

/// Runs frames until no check runs.
fn wait_check(h: &mut AppHarness) {
    crate::test_support::wait_until("the update check never finished", || {
        h.run_steps(1);
        app(h).update.status() != Status::Checking
    });
    h.run_steps(2);
}

/// Runs frames until the banner offers `v`.
fn wait_banner(h: &mut AppHarness, v: Version) {
    let text = banner_text(v);
    crate::test_support::wait_until("no banner", || {
        h.run_steps(1);
        h.query_by_label(&text).is_some()
    });
    h.run_steps(1);
}

fn calls(web: &FakeWeb) -> usize {
    web.calls.lock().unwrap().len()
}

fn button(h: &AppHarness, label: &str) -> Option<Rect> {
    h.query_all_by_role_and_label(Role::Button, label).next().map(|n| n.rect())
}

/// The top bar's panel.
fn top_rect(h: &AppHarness) -> Rect {
    crate::ui::widgets::panel_id_for_test(&h.ctx, "top").and_then(|p| egui::PanelState::load(&h.ctx, p)).expect("the top panel").outer_rect
}

static OPENED: AtomicUsize = AtomicUsize::new(0);

fn count_open() -> Result<(), String> {
    OPENED.fetch_add(1, Ordering::SeqCst);
    Err("no browser in this test".into())
}

#[test]
fn banner_offers_download_for_a_newer_version() {
    for (size, phone) in [(DESKTOP, false), (PHONE, true)] {
        let _touch = phone.then(crate::ui::widgets::phone_touch_for_test);
        let web = web_with(major(1));
        let mut h = app_on(&format!("update-banner-{phone}"), size, web.clone());
        wait_banner(&mut h, major(1));
        assert_eq!(calls(&web), 1, "{size:?}: one request");
        let download = button(&h, "Download").unwrap_or_else(|| panic!("{size:?}: Download"));
        let hide = button(&h, HIDE).unwrap_or_else(|| panic!("{size:?}: the close button"));
        assert!(button(&h, "Update").is_none(), "{size:?}: this copy can't update itself yet");
        let label = h.get_by_label(&banner_text(major(1))).rect();
        let top = top_rect(&h);
        for (what, r) in [("text", label), ("Download", download), ("close", hide)] {
            assert!(top.contains_rect(r), "{size:?}: the {what} {r:?} is in the top bar {top:?}");
        }
        if phone {
            let min = crate::ui::widgets::min_touch();
            for (what, r) in [("Download", download), ("close", hide)] {
                assert!(r.width() >= min - 0.5 && r.height() >= min - 0.5, "{what} {r:?} is at least {min}");
            }
        }
        // Download opens the release page; when it can't, a toast says why.
        h.state_mut().as_mut().unwrap().set_open_page_for_test(count_open);
        let before = OPENED.load(Ordering::SeqCst);
        press_button(&mut h, "Download");
        h.run_steps(2);
        assert_eq!(OPENED.load(Ordering::SeqCst), before + 1, "{size:?}: opened once");
        let toasts = app(&h).toasts.texts_for_test();
        assert!(toasts.iter().any(|t| t == "Could not open the browser: no browser in this test"), "{size:?}: {toasts:?}");
        assert!(h.query_by_label(&banner_text(major(1))).is_some(), "{size:?}: the banner stays");
    }
}

#[test]
fn closing_the_banner_hides_that_version_for_good() {
    let web = web_with(major(1));
    let mut h = app_on("update-close", DESKTOP, web.clone());
    wait_banner(&mut h, major(1));
    press_button(&mut h, HIDE);
    h.run_steps(2);
    assert!(h.query_by_label(&banner_text(major(1))).is_none(), "closed");
    assert!(button(&h, "Download").is_none());
    // Settings still says so, with Download.
    show_screen(&mut h, Screen::Settings);
    let out = format!("{} is out (you have {})", major(1), Version::this());
    assert!(h.query_by_label(&out).is_some(), "Settings: {out}");
    assert!(button(&h, "Download").is_some(), "Settings offers Download");
    // A new app on the same folder: none.
    let cache = app(&h).cache_dir.clone();
    let make = |cache: PathBuf| move |ctx: &egui::Context| App::styled(ctx, cache, None, crate::icons::offline);
    let mut again = with_app_made(Harness::builder().with_size(DESKTOP), make(cache.clone()));
    again.run_steps(3);
    assert!(again.query_by_label(&banner_text(major(1))).is_none(), "closed for good");
    // A newer one shows (here asked for in Settings).
    let newer = web_with(major(2));
    again.state_mut().as_mut().unwrap().set_update_web_for_test(newer.clone());
    show_screen(&mut again, Screen::Settings);
    press_label(&mut again, "Check for updates");
    wait_banner(&mut again, major(2));
    assert_eq!(calls(&newer), 1);
}

#[test]
fn no_banner_and_no_request_with_the_setting_off() {
    let mut h = harness("update-off", DESKTOP);
    show_screen(&mut h, Screen::Settings);
    let tick = "Tell me when there is a new version";
    assert!(h.query_by_label(tick).is_some(), "the setting");
    let sends = "Once a day the app asks GitHub for the number of the newest version; the request names only the app's version.";
    assert!(h.query_by_label(sends).is_some(), "what it sends");
    press_label(&mut h, tick);
    h.run_steps(2);
    assert!(!app(&h).display.settings.update_notify, "unticked");
    assert!(h.query_by_label(sends).is_none(), "off: nothing is asked once a day");
    crate::test_support::wait_until("the setting is saved", || {
        h.run_steps(1);
        !app(&h).saved_display().update_notify
    });
    let web = web_with(major(1));
    h.state_mut().as_mut().unwrap().set_update_web_for_test(web.clone());
    for screen in [Screen::Accounts, Screen::Swaps, Screen::Settings] {
        show_screen(&mut h, screen);
        h.run_steps(5);
    }
    assert_eq!(calls(&web), 0, "nothing sent");
    assert!(h.query_by_label(&banner_text(major(1))).is_none());
    assert_eq!(app(&h).update.status(), Status::NotYet);
    // Asked for: Settings says so, still no banner.
    press_label(&mut h, "Check for updates");
    wait_check(&mut h);
    assert_eq!(calls(&web), 1);
    assert!(h.query_by_label(&format!("{} is out (you have {})", major(1), Version::this())).is_some());
    assert!(h.query_by_label(&banner_text(major(1))).is_none(), "no banner with the setting off");
}

/// The setting already off in `settings.txt` when the app starts: it asks nothing, from
/// the first frame on.
#[test]
fn no_request_when_started_with_the_setting_off() {
    let dir = scratch_current("update-started-off");
    let store = crate::settings::LocalPaths::of(&dir.parent().unwrap().join("cache")).store();
    std::fs::create_dir_all(store.parent().unwrap()).unwrap();
    std::fs::write(&store, "pc.update_notify=false\n").unwrap();
    let web = web_with(major(1));
    let asked = web.clone();
    let mut h = with_app_made(Harness::builder().with_size(DESKTOP), move |ctx| {
        let mut app = open_dir(ctx, dir);
        app.set_update_web_for_test(asked);
        app
    });
    assert!(app(&h).ctl.settings_known() && !app(&h).display.settings.update_notify, "read as off at start");
    for screen in [Screen::Accounts, Screen::Swaps, Screen::Settings] {
        show_screen(&mut h, screen);
        h.run_steps(5);
    }
    assert_eq!(app(&h).update.status(), Status::NotYet);
    assert_eq!(calls(&web), 0, "nothing sent");
    assert!(h.query_by_label(&banner_text(major(1))).is_none());
}

#[test]
fn check_for_updates_says_newest_or_out() {
    let web = web_with(Version::this());
    let mut h = app_on("update-check", DESKTOP, web.clone());
    show_screen(&mut h, Screen::Settings);
    wait_check(&mut h);
    press_label(&mut h, "Check for updates");
    assert_eq!(app(&h).update.status(), Status::Checking, "it checks");
    wait_check(&mut h);
    let newest = format!("{} is the newest (checked ", Version::this());
    assert!(h.query_by_label_contains(&newest).is_some(), "{newest}");
    assert!(button(&h, "Download").is_none(), "nothing to download");
    assert!(h.query_by_label(&banner_text(Version::this())).is_none(), "no banner");
    web.answer(LATEST_URL, Ok(format!(r#"{{"tag_name":"v{}"}}"#, major(1)).into_bytes()));
    press_label(&mut h, "Check for updates");
    wait_check(&mut h);
    let out = format!("{} is out (you have {})", major(1), Version::this());
    assert!(h.query_by_label(&out).is_some(), "{out}");
    assert!(button(&h, "Download").is_some(), "Download");
    assert!(h.query_by_label(crate::update::check::RELEASE_PAGE).is_some(), "the page's address, to copy");
    // GitHub refusing, and an answer without a version: the known version stays.
    for (answer, says) in [(Err(429), "Last check failed: GitHub refused for now; trying again in an hour"), (Ok(b"<html>".to_vec()), "Last check failed: GitHub's answer had no version")] {
        web.answer(LATEST_URL, answer);
        press_label(&mut h, "Check for updates");
        wait_check(&mut h);
        assert!(h.query_by_label(says).is_some(), "{says}");
        assert!(h.query_by_label(&out).is_some(), "{out}");
    }
}

#[test]
fn a_failed_check_keeps_the_download_of_a_known_newer_version() {
    let web = web_with(major(1));
    let mut h = app_on("update-newer-failed", DESKTOP, web.clone());
    wait_banner(&mut h, major(1));
    press_button(&mut h, HIDE);
    show_screen(&mut h, Screen::Settings);
    web.answer(LATEST_URL, Err(503));
    press_label(&mut h, "Check for updates");
    wait_check(&mut h);
    let out = format!("{} is out (you have {})", major(1), Version::this());
    assert!(h.query_by_label(&out).is_some(), "{out}");
    assert!(button(&h, "Download").is_some(), "Download");
    assert!(h.query_by_label("Last check failed: GitHub's answer had no version").is_some(), "and why it failed");
}

#[test]
fn an_offline_check_is_quiet() {
    // No answer for any URL: offline.
    let web = Arc::new(FakeWeb::default());
    let mut h = app_on("update-offline", DESKTOP, web.clone());
    wait_check(&mut h);
    crate::test_support::wait_until("the automatic check", || {
        h.run_steps(1);
        calls(&web) > 0 && app(&h).update.status() != Status::Checking
    });
    h.run_steps(2);
    assert!(app(&h).toasts.texts_for_test().is_empty(), "no toast: {:?}", app(&h).toasts.texts_for_test());
    assert!(button(&h, "Download").is_none(), "no banner");
    show_screen(&mut h, Screen::Settings);
    assert!(h.query_by_label("Couldn't check: offline").is_some(), "Settings says why");
    assert_eq!(calls(&web), 1, "not again within five minutes");
    // Asked for, the same, still quiet.
    press_label(&mut h, "Check for updates");
    wait_check(&mut h);
    assert!(h.query_by_label("Couldn't check: offline").is_some());
    assert!(app(&h).toasts.texts_for_test().is_empty());
}

#[test]
fn the_banner_shows_on_every_screen() {
    for (size, phone) in [(DESKTOP, false), (egui::vec2(800.0, 800.0), false), (PHONE, true)] {
        let _touch = phone.then(crate::ui::widgets::phone_touch_for_test);
        let mut h = app_on(&format!("update-every-{}", size.x), size, web_with(major(1)));
        wait_banner(&mut h, major(1));
        for (screen, _) in Screen::tabs() {
            show_screen(&mut h, screen);
            let label = h.query_by_label(&banner_text(major(1))).unwrap_or_else(|| panic!("{size:?} {screen:?}: the banner")).rect();
            let top = top_rect(&h);
            assert!(top.contains_rect(label), "{size:?} {screen:?}: {label:?} in the top bar {top:?}");
            // The last row: nothing else of the bar is below it.
            let below: Vec<String> = h
                .query_all_by(|n| n.role() == Role::Button && n.label().is_some_and(|l| l != "Download" && l != HIDE))
                .filter(|n| top.contains_rect(n.rect()) && n.rect().top() >= label.bottom())
                .map(|n| n.accesskit_node().label().unwrap_or_default())
                .collect();
            assert!(below.is_empty(), "{size:?} {screen:?}: under the banner: {below:?}");
        }
    }
}

/// A newer version is out: the banner shows (for the wording sweep).
pub(super) fn newer_out(h: &mut AppHarness) {
    h.state_mut().as_mut().unwrap().set_update_web_for_test(web_with(major(1)));
    wait_banner(h, major(1));
}

/// Shows `screen` for a few frames.
fn show_screen(h: &mut AppHarness, screen: Screen) {
    h.state_mut().as_mut().unwrap().screen = screen;
    h.run_steps(3);
}
