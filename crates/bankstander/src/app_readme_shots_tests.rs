//! The README's screenshots (`docs/screenshots/`): the phone (412 x 915 points at x2),
//! rendered headless with wgpu on the test fixtures, with the item icons the app has
//! cached (`%LOCALAPPDATA%\bankstander\cache\item-icons`: open the app once to fill it).
//! Only the PNGs go in the repo, never the icons; the text is in Noto (never the
//! RuneScape fonts). The Highlights map and its place names are the game's, fetched from
//! archive.openrs2.org as the app does and kept with the demo video's (`target/demo/cache`).

use super::bank_tests::{self, tap};
use super::layout_tests::{screen_tab, shot_at};
use super::swaps_tests::is_line;
use super::*;

/// Writes `h`'s frame as `docs/screenshots/<name>.png`.
fn readme_png(h: &mut AppHarness, name: &str) {
    h.remove_cursor();
    h.run_steps(2);
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/screenshots");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{name}.png"));
    h.render().expect("wgpu render").save(&path).unwrap();
    eprintln!("wrote {}", path.display());
}

#[test]
#[ignore = "renders with wgpu; run with --ignored to refresh the README's screenshots"]
fn readme_shots() {
    assert!(std::env::var_os("BANKSTANDER_FONTS").is_none(), "the README's shots are in Noto: unset BANKSTANDER_FONTS");
    // Drawn as on Android: touch sizes, "Tap" wording, the phone's Settings.
    let _phone = crate::ui::widgets::phone_touch_for_test();
    let mut h = shot_at("readme-shot", (412.0, 915.0), 2.0);
    let cached = std::env::var_os("LOCALAPPDATA")
        .map(|l| Path::new(&l).join("bankstander").join("cache").join("item-icons"))
        .and_then(|d| std::fs::read_dir(d).ok())
        .is_some_and(|mut d| d.next().is_some());
    assert!(cached, "no cached item icons: open the app once (Bank) so it fetches them");
    let a = h.state_mut().as_mut().unwrap();
    // Everyday account names (the layout tests use long ones).
    let names = ["Skiller", "Test Main", "Iron Alt", "Test Alt"];
    let four = super::accounts_tests::four();
    a.ctl.set_names_for_test(four.iter().zip(names).map(|((id, _), n)| (id.clone(), Some(n.to_owned()))).collect());
    h.run_steps(3);
    readme_png(&mut h, "accounts");

    screen_tab(&mut h, "Swaps", Screen::Swaps);
    bank_tests::settle_icons(&mut h);
    readme_png(&mut h, "swaps");
    // A line with several options, reordered.
    let banker = h.query_all_by(|n| n.label().is_some_and(|l| is_line(&l) && l.starts_with("Banker"))).next().map(|n| n.rect());
    tap(&mut h, banker.expect("the Banker line").center(), PointerButton::Primary);
    h.run_steps(3);
    readme_png(&mut h, "swap-editor");
    if h.query_by_label("Back to swaps").is_some() {
        press_button(&mut h, "Back to swaps");
        h.run_steps(2);
    }

    screen_tab(&mut h, "Bank", Screen::Bank);
    bank_tests::settle_icons(&mut h);
    readme_png(&mut h, "bank");

    screen_tab(&mut h, "Ground items", Screen::Ground);
    bank_tests::settle_icons(&mut h);
    readme_png(&mut h, "ground");

    highlights_shot(&mut h);
}

/// Highlights: made-up tile markers around Lumbridge Castle on the game's map, one of them
/// open (zoomed out a little to show the castle).
fn highlights_shot(h: &mut AppHarness) {
    use super::highlights_tests::{files, read_of, set_read, settle_map, to_markers};
    let cache = super::demo_video_tests::game_cache();
    let a = h.state_mut().as_mut().unwrap();
    a.menus.index = Some(super::demo_video_tests::game_menus(&cache));
    a.drawn_map = super::demo_video_tests::game_map(&cache);
    let tiles: [(&str, &[&str]); 1] = [("50_50_thl.json", &["0,22,18", "0,16,19", "0,8,20", "0,29,23", "0,35,18", "0,36,18", "1,9,22"])];
    set_read(h, read_of(&files(&[], &tiles)));
    screen_tab(h, "Highlights", Screen::Highlights);
    to_markers(h);
    press_label(h, "3222, 3218");
    h.run_steps(2);
    for _ in 0..2 {
        press_button(h, "Zoom out");
        h.run_steps(2);
    }
    settle_map(h);
    readme_png(h, "highlights");
}
