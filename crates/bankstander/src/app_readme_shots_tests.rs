//! The README's screenshots (`docs/screenshots/`): the phone (412 x 915 points at x2),
//! rendered headless with wgpu on the test fixtures, with the item icons the app has
//! cached (`%LOCALAPPDATA%\bankstander\cache\item-icons`: open the app once to fill it).
//! Only the PNGs go in the repo, never the icons; the text is in Noto (never the
//! RuneScape fonts). The Highlights map is drawn from a made-up landscape (synthetic
//! regions in an in-memory OpenRS2), never the game's map.

use super::bank_tests::{self, tap};
use super::layout_tests::{screen_tab, shot_at};
use super::swaps_tests::is_line;
use super::*;
use osrs_map::testutil::{def_groups, fake_region_files, locs, FakeFetch};
use osrs_map::Loc;
use std::sync::Arc;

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

/// The made-up cache the Highlights map is drawn from.
const LANDSCAPE: u32 = 7;

/// The overlay of a made-up village's ground at world tile (`x`, `y`): none on the grass
/// (underlay 0 everywhere), 0 (water) on the river and the pond, 1 (brown) on the roads
/// and the house floors.
fn ground_at(x: i32, y: i32) -> Option<u16> {
    let (fx, fy) = (x as f32, y as f32);
    let road = (fx - (3226.0 + 3.0 * (fy / 11.0).sin())).abs() <= 1.0 || ((y - 3215).abs() <= 1 && (3190..=3262).contains(&x));
    let river = (fy - (3238.0 + 4.0 * (fx / 9.0).sin())).abs() <= 2.5;
    let pond = (x - 3249).pow(2) + (y - 3203).pow(2) <= 30;
    let floor = HOUSES.iter().any(|&(x0, y0, x1, y1)| (x0..=x1).contains(&x) && (y0..=y1).contains(&y));
    if road || floor {
        Some(1)
    } else if river || pond {
        Some(0)
    } else {
        None
    }
}

/// The village's houses: their west and south edges, then east and north (inclusive).
const HOUSES: [(i32, i32, i32, i32); 5] = [(3209, 3218, 3216, 3224), (3231, 3218, 3239, 3225), (3213, 3203, 3220, 3209), (3232, 3203, 3238, 3208), (3206, 3245, 3214, 3251)];

/// Region (`rx`, `ry`)'s terrain file: the ground floor from [`ground_at`], the floors
/// above empty (as `osrs_map::testutil::terrain` writes it).
fn landscape_terrain(rx: u8, ry: u8) -> Vec<u8> {
    let mut out = Vec::new();
    for plane in 0..4 {
        for lx in 0..64 {
            for ly in 0..64 {
                if plane > 0 {
                    out.extend(0u16.to_be_bytes());
                    continue;
                }
                if let Some(overlay) = ground_at(i32::from(rx) * 64 + lx, i32::from(ry) * 64 + ly) {
                    out.extend(2u16.to_be_bytes());
                    out.extend((overlay + 1).to_be_bytes());
                }
                out.extend(82u16.to_be_bytes());
                out.extend(1u16.to_be_bytes());
                out.push(7);
            }
        }
    }
    out
}

/// Region (`rx`, `ry`)'s locs: the houses' walls (loc 1) with a door (loc 2) on the side
/// facing the road, and trees (loc 3, a map symbol) scattered on the grass.
fn landscape_locs(rx: u8, ry: u8) -> Vec<Loc> {
    let (ox, oy) = (i32::from(rx) * 64, i32::from(ry) * 64);
    let mut out = Vec::new();
    let mut put = |id: u32, kind: u8, rotation: u8, x: i32, y: i32| {
        if (ox..ox + 64).contains(&x) && (oy..oy + 64).contains(&y) {
            out.push(Loc { id, kind, rotation, plane: 0, x: (x - ox) as u8, y: (y - oy) as u8 });
        }
    };
    for &(x0, y0, x1, y1) in &HOUSES {
        let door_x = if x1 < 3226 { x1 } else { x0 };
        let door_y = (y0 + y1) / 2;
        for y in y0..=y1 {
            put(if x0 == door_x && y == door_y { 2 } else { 1 }, 0, 0, x0, y);
            put(if x1 == door_x && y == door_y { 2 } else { 1 }, 0, 2, x1, y);
        }
        for x in x0..=x1 {
            put(1, 0, 1, x, y1);
            put(1, 0, 3, x, y0);
        }
    }
    for x in ox..ox + 64 {
        for y in oy..oy + 64 {
            // A tree on about one grass tile in 25, never beside a road, house or water.
            let hash = (x.wrapping_mul(73_856_093) ^ y.wrapping_mul(19_349_663)).rem_euclid(25);
            let clear = (-2..=2).all(|dx| (-2..=2).all(|dy| ground_at(x + dx, y + dy).is_none()));
            if hash == 0 && clear {
                put(3, 10, 0, x, y);
            }
        }
    }
    out
}

/// An in-memory OpenRS2 (synthetic data only) with cache [`LANDSCAPE`]: the made-up
/// definitions and the village's regions.
fn landscape() -> Arc<FakeFetch> {
    let regions: Vec<_> = (48..=52u8).flat_map(|rx| (47..=52u8).map(move |ry| fake_region_files(rx, ry, &landscape_terrain(rx, ry), &locs(&landscape_locs(rx, ry))))).collect();
    let fetch = Arc::new(FakeFetch::new());
    fetch.add_cache(LANDSCAPE, &def_groups(), &regions);
    fetch
}

/// Highlights: made-up NPC highlights and tile markers around the made-up village, one
/// marker open on the map (zoomed out a little to show the village).
fn highlights_shot(h: &mut AppHarness) {
    use super::highlights_tests::{files, read_of, set_read, settle_map, to_markers};
    let dir = std::env::temp_dir().join(format!("bankstander-readme-map-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let a = h.state_mut().as_mut().unwrap();
    a.drawn_map = crate::drawn_map::DrawnMap::new(&dir, landscape(), Arc::new(|| Some(LANDSCAPE)));
    let label = |name: &str, x: u32, y: u32, size: u8| osrs_menus::MapLabel { name: name.into(), x, y, plane: 0, size };
    let menus = a.menus.index.as_deref().cloned().unwrap_or_else(|| super::sample_menus(2778));
    a.menus.index = Some(Arc::new(menus.with_labels(Some(vec![label("Testville", 3225, 3220, 1), label("Testmill", 3210, 3248, 0)]))));
    let tags = ["2|Banker|Talk-to||Bank|Collect||||||", "2|Testwick Elf|Talk-to|||||||||", "2|Goblin (level-2)||Attack||||||||", "2|Testpond spot|Lure|Bait||||||||"];
    let tiles: [(&str, &[&str]); 1] = [("50_50_thl.json", &["0,26,15", "0,17,21", "0,30,21", "0,26,38", "0,44,5", "0,45,5", "1,12,21"])];
    set_read(h, read_of(&files(&tags, &tiles)));
    screen_tab(h, "Highlights", Screen::Highlights);
    to_markers(h);
    press_label(h, "3226, 3215");
    h.run_steps(2);
    for _ in 0..2 {
        press_button(h, "Zoom out");
        h.run_steps(2);
    }
    settle_map(h);
    readme_png(h, "highlights");
    let _ = std::fs::remove_dir_all(&dir);
}
