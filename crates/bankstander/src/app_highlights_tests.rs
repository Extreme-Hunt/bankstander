//! The Highlights screen driven headless (egui_kittest; synthetic input into the app's
//! own queue only), on scratch copies of the test fixtures with a synthesised
//! `Highlights/` read put in the open workspace.

use super::bank_tests::{retype, wait_sync_idle};
use super::*;
use crate::drawn_map::{no_network, DrawnMap, Newest};
use crate::session::HighlightsRead;
use crate::ui::map::{centre_bounds, regions_in_view, tile_at, to_screen, to_world, MapView, LEAST_PPT, LOADING_STRIP, MAX_PPT, NO_PICTURE_STRIP, OFFLINE_STRIP, OLDER_STRIP, OPEN_PPT, STRIP_SETTLE};
use crate::ui::highlights::{mark_label, marked_already, move_hint, move_label, pick_hint, MapMode, BACK_TO_LIST, BUILD_MENUS, CANCEL, GROUND_LINE, KEPT_HEAD, MAP_HINT, MARKERS_UNREADABLE, MARK_A_TILE, MARK_NONE, MARK_TITLE, MOVE, NO_LABELS, NO_MARKERS, NO_MARKERS_HOW, NO_TAGS, NO_TAGS_HOW, READ_ONLY, REMOVE, TAGS_BUILD_MENUS, TAGS_REFRESH_MENUS, TAGS_UNREADABLE, TAG_ALL, TAG_TITLE, TRY_AGAIN, UNREADABLE};
use crate::ui::map::Tile;
use eframe::egui::accesskit::Role;
use osrs_formats::Highlights;
use osrs_map::testutil::{def_groups, fake_region_files, locs, FakeFetch, FakeRegion};
use std::sync::Arc;

const DESKTOP: egui::Vec2 = egui::Vec2::new(1280.0, 800.0);
const PHONE: egui::Vec2 = egui::Vec2::new(360.0, 800.0);

/// The folder's files as the game writes them: NPC tags under "6", tile markers per region.
pub(super) fn files(tags: &[&str], tiles: &[(&str, &[&str])]) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    if !tags.is_empty() {
        out.push(("groups_hl.json".to_string(), serde_json::json!({ "6": tags }).to_string().into_bytes()));
    }
    for (file, lines) in tiles {
        out.push((file.to_string(), serde_json::json!({ "6": lines }).to_string().into_bytes()));
    }
    out
}

/// A Highlights folder as read: what it reads as, and its files (see
/// `session::read_highlights`).
pub(super) type Read = (HighlightsRead, osrs_sync::FileSet);

pub(super) fn read_of(files: &[(String, Vec<u8>)]) -> Read {
    let set = files.iter().map(|(n, d)| (osrs_sync::RelName::new(&format!("Highlights/{n}")).unwrap(), d.clone())).collect();
    (HighlightsRead::Read(Highlights::from_files(files.iter().map(|(n, d)| (n.as_str(), d.as_slice())))), set)
}

/// A folder read as none, or (with `why`) unreadable.
fn read_none(why: Option<&str>) -> Read {
    let read = why.map_or(HighlightsRead::Read(Highlights::default()), |why| HighlightsRead::Unreadable(why.into()));
    (read, osrs_sync::FileSet::new())
}

const BANKER: &str = "2|Banker|Talk-to||Bank|Collect||||||";
const BANKER_BARE: &str = "2|Banker|||||||||";
const GOBLIN: &str = "2|Goblin (level-2)||Attack||||||||";

/// Two regions: (50, 50) with two markers (one upstairs), (45, 51) with one.
fn sample() -> Read {
    read_of(&files(&[BANKER, BANKER_BARE, GOBLIN], &[("50_50_thl.json", &["0,3,5", "1,10,0"]), ("45_51_thl.json", &["0,54,18"])]))
}

/// Puts `read` in the open workspace.
pub(super) fn set_read(h: &mut AppHarness, read: Read) {
    h.state_mut().as_mut().unwrap().ws.as_mut().unwrap().session.reload_highlights(read.0, read.1);
    h.run_steps(2);
}

/// The app at `size` with `read` open on the Highlights screen.
fn on_highlights(tag: &str, size: egui::Vec2, read: Read) -> AppHarness {
    let mut h = harness(tag, size);
    wait_sync_idle(&mut h);
    set_read(&mut h, read);
    h.state_mut().as_mut().unwrap().screen = Screen::Highlights;
    h.run_steps(3);
    h
}

/// The tab whose label starts with `name` ("Tile markers · 3").
fn tab_label(h: &AppHarness, name: &str) -> String {
    let prefix = format!("{name} \u{b7} ");
    let label = h.get_all_by(|n| n.role() == Role::Button && n.label().is_some_and(|l| l.starts_with(&prefix))).next().unwrap_or_else(|| panic!("no tab {name:?}")).accesskit_node().label().unwrap().to_string();
    label
}

pub(super) fn to_markers(h: &mut AppHarness) {
    let label = tab_label(h, "Tile markers");
    press_label(h, &label);
    h.run_steps(2);
}

/// The last frame's painted texts reading exactly `text`: rect and colour.
pub(super) fn painted(h: &AppHarness, text: &str) -> Vec<(Rect, egui::Color32)> {
    fn walk(s: &egui::Shape, text: &str, out: &mut Vec<(Rect, egui::Color32)>) {
        match s {
            egui::Shape::Text(t) if t.galley.text() == text => {
                let colour = t.override_text_color.unwrap_or(t.galley.job.sections[0].format.color);
                out.push((t.galley.rect.translate(t.pos.to_vec2()), colour));
            }
            egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, text, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    for cs in &h.output().shapes {
        walk(&cs.shape, text, &mut out);
    }
    out
}

/// A node's text: its label, or a label's value.
fn text_of(n: &egui_kittest::Node<'_>) -> String {
    let a = n.accesskit_node();
    a.label().or(a.value()).unwrap_or_default().to_string()
}

fn shows(h: &AppHarness, text: &str) -> bool {
    !painted(h, text).is_empty()
}

#[test]
fn ctrl5_and_six_cell_nav_open_highlights() {
    let mut h = harness("hl-ctrl5", DESKTOP);
    wait_sync_idle(&mut h);
    ctrl(&mut h, egui::Key::Num5);
    assert_eq!(app(&h).screen, Screen::Highlights, "Ctrl+5 opens Highlights");
    ctrl(&mut h, egui::Key::Comma);
    assert_eq!(app(&h).screen, Screen::Settings, "Ctrl+, opens Settings");
    // The tab says its key.
    h.get_by_label("Highlights").click();
    h.run_steps(2);
    assert_eq!(app(&h).screen, Screen::Highlights, "the tab opens it");
    drop(h);
    let mut h = harness("hl-nav", PHONE);
    wait_sync_idle(&mut h);
    let names = ["Accounts", "Swaps", "Bank", "Ground items", "Highlights", "Settings"];
    let cells: Vec<Rect> = names.iter().map(|l| h.get_by_role_and_label(Role::Button, l).rect()).collect();
    // Six cells in a row, side by side across the screen (each as wide as its name
    // needs here: see `nav_fits_327_360_412pt`).
    for (i, (c, l)) in cells.iter().zip(names).enumerate() {
        assert!((c.top() - cells[0].top()).abs() < 0.5, "{l}: one row: {cells:?}");
        let left = if i == 0 { 0.0 } else { cells[i - 1].right() };
        assert!((c.left() - left).abs() < 0.5, "{l}: right after the cell before: {cells:?}");
    }
    assert!((cells[5].right() - PHONE.x).abs() < 0.5, "across the screen");
    press_button(&mut h, "Highlights");
    h.run_steps(2);
    assert_eq!(app(&h).screen, Screen::Highlights);
}

#[test]
fn npc_rows_show_options_line() {
    let h = on_highlights("hl-npc-rows", PHONE, sample());
    assert_eq!(tab_label(&h, "NPC highlights"), "NPC highlights \u{b7} 3");
    assert_eq!(tab_label(&h, "Tile markers"), "Tile markers \u{b7} 3");
    let bankers = painted(&h, "Banker");
    assert_eq!(bankers.len(), 2, "two Bankers, two rows: {bankers:?}");
    let options = painted(&h, "Talk-to \u{b7} Bank \u{b7} Collect");
    let bare = painted(&h, "no menu options");
    assert_eq!((options.len(), bare.len()), (1, 1));
    for (line, name) in [(options[0], bankers[0]), (bare[0], bankers[1])] {
        assert_eq!(line.1, theme::MUTED, "the options line is muted");
        assert!(line.0.top() >= name.0.bottom() - 0.5 && line.0.top() - name.0.bottom() < 8.0, "{line:?} under its name {name:?}");
        assert!((line.0.left() - name.0.left()).abs() < 0.5, "lined up with the name");
    }
    assert!(shows(&h, "Goblin (level-2)") && shows(&h, "Attack"));
    assert_eq!(h.query_all_by_label("Banker, Talk-to \u{b7} Bank \u{b7} Collect").count(), 1, "each row read out by its name and options");
    assert_eq!(h.query_all_by_label("Banker, no menu options").count(), 1);
    assert_eq!(h.query_all_by_label_contains("Untag").count(), 3, "each tag can be untagged");
    assert!(h.query_by_label_contains("Remove").is_none(), "a tag is untagged, not removed");
}

#[test]
fn ground_items_line_under_npc_list() {
    let mut h = on_highlights("hl-ground-line", PHONE, sample());
    let line = painted(&h, GROUND_LINE);
    assert_eq!(line.len(), 1, "the line once");
    assert_eq!(line[0].1, theme::MUTED);
    let last = painted(&h, "Goblin (level-2)")[0].0;
    assert!(line[0].0.top() > last.bottom(), "under the list: {line:?} {last:?}");
    let options = painted(&h, "Attack")[0].0;
    assert!(line[0].0.top() - options.bottom() < 40.0, "right under the last row, not at the screen's foot: {line:?} {options:?}");
    let nav = h.get_by_role_and_label(Role::Button, "Highlights").rect();
    assert!(line[0].0.bottom() <= nav.top(), "above the navigation");
    to_markers(&mut h);
    assert!(!shows(&h, GROUND_LINE), "only under the NPC highlights");
}

#[test]
fn no_labels_groups_by_position_and_says_build() {
    let mut h = on_highlights("hl-by-position", PHONE, sample());
    to_markers(&mut h);
    let here = painted(&h, "Around 3232, 3232");
    let there = painted(&h, "Around 2912, 3296");
    assert_eq!((here.len(), there.len()), (1, 1), "a place per region");
    assert!(there[0].0.top() < here[0].0.top(), "by position, west first");
    assert!(h.query_by_role_and_label(Role::Heading, "Around 3232, 3232, 2\u{a0}tiles").is_some(), "a place is a heading");
    assert!((here[0].0.left() - painted(&h, "3203, 3205")[0].0.left()).abs() < 0.5, "its name lined up with its markers'");
    assert!(shows(&h, "2\u{a0}tiles") && shows(&h, "1\u{a0}tile"), "each with its count");
    // Its markers under it, each with its floor.
    let (a, b) = (painted(&h, "3203, 3205")[0].0, painted(&h, "3210, 3200")[0].0);
    assert!(a.top() > here[0].0.bottom() && b.top() > a.bottom(), "the place's markers under it in order");
    assert!(shows(&h, "Ground") && shows(&h, "Floor 1"));
    assert!(h.query_by_label("3210, 3200").is_some_and(|n| n.accesskit_node().value().as_deref() == Some("Floor 1")), "read out with its floor");
    // No region numbers or file names anywhere.
    for n in h.query_all_by(|_| true) {
        for t in n.accesskit_node().label().into_iter().chain(n.accesskit_node().value()) {
            assert!(!t.contains("_thl") && !t.contains("50_50") && !t.contains("region"), "{t:?}");
        }
    }
    // The menus not built: said, with where to build them; once built, not.
    assert!(app(&h).menus.index.is_none());
    assert!(shows(&h, BUILD_MENUS), "says to build the menus");
    assert!(!shows(&h, NO_LABELS));
    // Built without labels (an older index) while the list shows: the line is as the
    // grouping was made until the list is opened again; then it says so, with what to do.
    h.state_mut().as_mut().unwrap().menus.index = Some(Arc::new(super::sample_menus(2778)));
    h.run_steps(2);
    assert!(shows(&h, BUILD_MENUS) && !shows(&h, NO_LABELS), "as on entry");
    let tags = tab_label(&h, "NPC highlights");
    press_label(&mut h, &tags);
    h.run_steps(2);
    to_markers(&mut h);
    assert!(!shows(&h, BUILD_MENUS));
    assert_eq!(painted(&h, NO_LABELS).first().map(|p| p.1), Some(theme::MUTED), "says the menus have no place names");
    assert!(shows(&h, "Around 3232, 3232"), "still by position");
    // Labels or not, a place is never a region number.
    for n in h.query_all_by(|_| true) {
        for t in n.accesskit_node().label().into_iter().chain(n.accesskit_node().value()) {
            assert!(!t.contains("region"), "{t:?}");
        }
    }
}

/// The sample menus with made-up map labels: Testville by the (50, 50) markers, Testford
/// by the (45, 51) one, a large label (a kingdom) over both, and one far away.
fn menus_with_labels() -> Arc<osrs_menus::MenuIndex> {
    let label = |name: &str, plane: u8, x: u32, y: u32, size: u8| osrs_menus::MapLabel { name: name.into(), x, y, plane, size };
    let labels = vec![
        label("Testville", 0, 3205, 3205, 0),
        label("Testford", 0, 2930, 3280, 1),
        label("Kingdom of Testia", 0, 3100, 3250, osrs_menus::LABEL_LARGE),
        label("Testmoor", 0, 1000, 1000, 0),
    ];
    Arc::new(super::sample_menus(2778).with_labels(Some(labels)))
}

/// The sample with a marker near no label: (60, 60).
fn sample_with_far_marker() -> Read {
    read_of(&files(&[BANKER], &[("50_50_thl.json", &["0,3,5", "1,10,0"]), ("45_51_thl.json", &["0,54,18"]), ("60_60_thl.json", &["0,0,0"])]))
}

#[test]
fn markers_grouped_by_place_with_counts() {
    let mut h = harness("hl-by-place", PHONE);
    wait_sync_idle(&mut h);
    h.state_mut().as_mut().unwrap().menus.index = Some(menus_with_labels());
    set_read(&mut h, sample_with_far_marker());
    h.state_mut().as_mut().unwrap().screen = Screen::Highlights;
    h.run_steps(3);
    to_markers(&mut h);
    // Named by the nearest label, named places first (by name), then by position.
    let heads = ["Testford, 1\u{a0}tile", "Testville, 2\u{a0}tiles", "Around 3872, 3872, 1\u{a0}tile"];
    let tops: Vec<f32> = heads.iter().map(|l| h.get_by_role_and_label(Role::Heading, l).rect().top()).collect();
    assert!(tops.windows(2).all(|w| w[0] < w[1]), "in that order: {tops:?}");
    assert!(!shows(&h, "Kingdom of Testia") && !shows(&h, "Testmoor"), "a large label or a far one names nothing");
    assert!(!shows(&h, "Around 3232, 3232") && !shows(&h, "Around 2912, 3296"), "no position names where a label is near");
    // Under its name, each place's markers: Testville's both floors.
    let (town, a, b) = (painted(&h, "Testville")[0].0, painted(&h, "3203, 3205")[0].0, painted(&h, "3210, 3200")[0].0);
    let next = painted(&h, "Around 3872, 3872")[0].0;
    assert!(town.bottom() < a.top() && a.bottom() < b.top() && b.bottom() < next.top(), "{town:?} {a:?} {b:?} {next:?}");
    assert!(!shows(&h, BUILD_MENUS) && !shows(&h, NO_LABELS), "labels known: no line about them");
    // The search looks in the places' names.
    let field = h.get_by_role(Role::TextInput).rect().center();
    retype(&mut h, field, "testv");
    assert!(shows(&h, "Testville") && !shows(&h, "Testford") && !shows(&h, "Around 3872, 3872"), "only Testville matches");
    // The map page is titled by the marker's place, its floors counting the place's markers.
    press_label(&mut h, "3210, 3200");
    h.run_steps(2);
    assert!(map_shown(&h) && shows(&h, "Testville") && shows(&h, "3210, 3200 \u{b7} Floor 1"));
    for label in ["Ground, 1 here", "Floor 1, 1 here", "Floor 2, none here"] {
        assert!(h.query_by_role_and_label(Role::RadioButton, label).is_some(), "{label}");
    }
    drop(h);
    // Side by side: the list's headings and the map's title (the first place, none picked).
    let mut h = harness("hl-by-place-desk", DESKTOP);
    wait_sync_idle(&mut h);
    h.state_mut().as_mut().unwrap().menus.index = Some(menus_with_labels());
    set_read(&mut h, sample_with_far_marker());
    h.state_mut().as_mut().unwrap().screen = Screen::Highlights;
    h.run_steps(3);
    to_markers(&mut h);
    assert!(h.query_by_role_and_label(Role::Heading, "Testville, 2\u{a0}tiles").is_some());
    assert_eq!(painted(&h, "Testford").len(), 2, "a heading in the list and the map's title");
    assert!(h.query_by_role_and_label(Role::RadioButton, "Ground, 1 here").is_some(), "Testford's one marker counted");
}

/// Menus losing their labels while the list shows (a Refresh that couldn't read them):
/// the list keeps its names, and no line says they're missing, until it is opened again.
#[test]
fn labels_going_mid_visit_keep_names_and_line() {
    let mut h = harness("hl-labels-gone", PHONE);
    wait_sync_idle(&mut h);
    h.state_mut().as_mut().unwrap().menus.index = Some(menus_with_labels());
    set_read(&mut h, sample_with_far_marker());
    h.state_mut().as_mut().unwrap().screen = Screen::Highlights;
    h.run_steps(3);
    to_markers(&mut h);
    assert!(shows(&h, "Testville") && !shows(&h, NO_LABELS));
    let n = app(&h).highlights.places_for_test().groupings();
    h.state_mut().as_mut().unwrap().menus.index = Some(Arc::new(super::sample_menus(2778)));
    h.run_steps(5);
    assert!(shows(&h, "Testville") && !shows(&h, "Around 3232, 3232"), "names kept mid-visit");
    assert!(!shows(&h, NO_LABELS) && !shows(&h, BUILD_MENUS), "and no line");
    assert_eq!(app(&h).highlights.places_for_test().groupings(), n, "not regrouped");
    // A new read meanwhile is grouped with the labels the list was opened with.
    set_read(&mut h, sample_with_far_marker());
    assert!(shows(&h, "Testville") && !shows(&h, NO_LABELS));
    // Opened again: by position, with the line.
    let tags = tab_label(&h, "NPC highlights");
    press_label(&mut h, &tags);
    h.run_steps(2);
    to_markers(&mut h);
    assert!(shows(&h, "Around 3232, 3232") && shows(&h, NO_LABELS));
}

/// A tab switch is an entry: the frame that shows Tile markers after the tap already has
/// its places and line as grouped then, never the last grouping's line.
#[test]
fn tab_switch_shows_no_stale_line() {
    let mut h = on_highlights("hl-tab-stale", PHONE, sample_with_far_marker());
    // The visit began without menus (on NPC highlights); they come with labels meanwhile.
    h.state_mut().as_mut().unwrap().menus.index = Some(menus_with_labels());
    h.run_steps(2);
    let label = tab_label(&h, "Tile markers");
    press_label(&mut h, &label);
    assert!(shows(&h, "Testville"), "the tap's frame shows Tile markers, named by the labels");
    assert!(!shows(&h, BUILD_MENUS) && !shows(&h, NO_LABELS), "with no stale line");
}

#[test]
fn labels_arriving_mid_visit_dont_regroup() {
    let mut h = on_highlights("hl-labels-mid", PHONE, sample_with_far_marker());
    to_markers(&mut h);
    assert!(shows(&h, "Around 3232, 3232") && shows(&h, BUILD_MENUS));
    let n = app(&h).highlights.places_for_test().groupings();
    // The menus are built (with labels) while the list shows: it stays as it was.
    h.state_mut().as_mut().unwrap().menus.index = Some(menus_with_labels());
    h.run_steps(5);
    assert!(shows(&h, "Around 3232, 3232") && !shows(&h, "Testville"), "not regrouped mid-visit");
    assert_eq!(app(&h).highlights.places_for_test().groupings(), n);
    assert!(shows(&h, BUILD_MENUS) && !shows(&h, NO_LABELS), "the line stays with the list it explains");
    // A new read while the list shows is grouped again, still as on entry (by position).
    set_read(&mut h, sample_with_far_marker());
    assert!(shows(&h, "Around 3232, 3232") && !shows(&h, "Testville"));
    // The next visit names places by the labels.
    h.state_mut().as_mut().unwrap().screen = Screen::Swaps;
    h.run_steps(3);
    h.state_mut().as_mut().unwrap().screen = Screen::Highlights;
    h.run_steps(3);
    to_markers(&mut h);
    assert!(shows(&h, "Testville") && !shows(&h, "Around 3232, 3232"), "labels known on entry are used");
    assert!(!shows(&h, BUILD_MENUS) && !shows(&h, NO_LABELS), "the line goes with the names coming");
    assert!(shows(&h, "Around 3872, 3872"), "a marker near no label keeps its position name");
    // The labels are made once for the menus in use, not per frame; new menus, new labels.
    let made = |h: &mut AppHarness| h.state_mut().as_mut().unwrap().menus.labels().map(Arc::as_ptr);
    let first = made(&mut h);
    h.run_steps(3);
    assert!(first.is_some() && made(&mut h) == first);
    h.state_mut().as_mut().unwrap().menus.index = Some(Arc::new(super::sample_menus(2778)));
    assert_eq!(made(&mut h), None, "menus without labels have none");
}

#[test]
fn empty_states_both_tabs() {
    let mut h = on_highlights("hl-empty", PHONE, read_none(None));
    assert_eq!(tab_label(&h, "NPC highlights"), "NPC highlights \u{b7} 0");
    assert!(shows(&h, NO_TAGS));
    let how = painted(&h, NO_TAGS_HOW);
    assert_eq!(how.len(), 1);
    assert_eq!(how[0].1, theme::MUTED, "how to add one, muted");
    to_markers(&mut h);
    assert!(shows(&h, NO_MARKERS));
    assert!(!shows(&h, NO_TAGS) && !shows(&h, BUILD_MENUS), "nothing to name: no build line");
}

/// The search box's text.
fn search_text(h: &AppHarness) -> String {
    h.get_by_role(Role::TextInput).accesskit_node().value().unwrap_or_default().to_string()
}

#[test]
fn search_no_match_keeps_text() {
    let mut h = on_highlights("hl-search", DESKTOP, sample());
    let field = h.get_by_role(Role::TextInput).rect().center();
    retype(&mut h, field, "gob");
    assert!(shows(&h, "Goblin (level-2)") && !shows(&h, "Banker"), "filtered by name");
    retype(&mut h, field, "dragon");
    assert!(shows(&h, "No NPC highlight matches \"dragon\"."));
    assert_eq!(search_text(&h), "dragon", "the box keeps what was typed");
    assert!(!shows(&h, NO_TAGS));
    to_markers(&mut h);
    assert_eq!(search_text(&h), "", "another tab starts unsearched");
    let field = h.get_by_role(Role::TextInput).rect().center();
    retype(&mut h, field, "2912");
    assert!(shows(&h, "Around 2912, 3296") && !shows(&h, "Around 3232, 3232"), "places searched by name");
    retype(&mut h, field, "dray");
    assert!(shows(&h, "No place matches \"dray\"."));
    assert_eq!(search_text(&h), "dray");
}

#[test]
fn unreadable_highlights_says_why() {
    let why = "46_51_thl.json changed while it was being read. The game may be writing it.";
    let h = on_highlights("hl-unreadable", PHONE, read_none(Some(why)));
    assert!(h.query_by_label(&format!("{UNREADABLE}{why}")).is_some(), "says it can't be read, and why");
    assert!(h.query_by_role_and_label(Role::Button, TRY_AGAIN).is_some(), "and offers to try again");
    assert!(!shows(&h, NO_TAGS) && !shows(&h, NO_MARKERS), "never taken for none");
}

#[test]
fn kept_files_listed_muted() {
    let mut fs = files(&[BANKER, "1|Single Banker"], &[("50_50_thl.json", &["0,3,5", "9,9"])]);
    fs.push(("notes.txt".into(), b"mine".to_vec()));
    fs.push(("51_50_thl.json".into(), b"{not json".to_vec()));
    fs.push(("52_50_thl.json".into(), vec![b' '; (1 << 20) + 1]));
    let mut h = on_highlights("hl-kept", DESKTOP, read_of(&fs));
    let muted = |h: &AppHarness, t: &str| painted(h, t).first().is_some_and(|p| p.1 == theme::MUTED);
    assert!(muted(&h, KEPT_HEAD), "a muted heading");
    // Under NPC highlights: the tags' file's other line, and the file the app doesn't read.
    for t in ["groups_hl.json", "1\u{a0}line not shown", "notes.txt", "not a file the app reads"] {
        assert!(muted(&h, t), "{t:?} listed muted");
    }
    assert!(!shows(&h, "51_50_thl.json"), "a markers file under Tile markers only");
    let head = painted(&h, KEPT_HEAD)[0].0;
    assert!(head.top() > painted(&h, "Banker")[0].0.bottom(), "under the list");
    let ground = painted(&h, GROUND_LINE)[0].0;
    assert!(head.top() > ground.bottom() && head.top() - ground.bottom() < 24.0, "right under the ground items' line, no blank row: {ground:?} {head:?}");
    to_markers(&mut h);
    for t in ["50_50_thl.json", "51_50_thl.json", "52_50_thl.json", "over 1 MiB, not read", "notes.txt"] {
        assert!(muted(&h, t), "{t:?} listed muted");
    }
    assert!(h.query_by_label_contains("51_50_thl.json, can't be read: ").is_some(), "read out with why");
    assert!(!shows(&h, "groups_hl.json"), "the tags' file under NPC highlights only");
}

/// A file whose lines are all of a shape this version can't show is never "none yet": a
/// warning line says how much is kept, on each tab, alongside what is shown too.
#[test]
fn unshown_lines_never_read_as_none_both_tabs() {
    let tags = |h: &AppHarness, t: &str| painted(h, t).first().is_some_and(|p| p.1 == theme::WARNING);
    let fs = vec![("groups_hl.json".to_string(), br#"{"6":"text"}"#.to_vec()), ("50_50_thl.json".to_string(), br#"{"6":["0,3,5,1","0,1,2,3"]}"#.to_vec())];
    let mut h = on_highlights("hl-unshown", PHONE, read_of(&fs));
    assert!(tags(&h, "groups_hl.json has an entry this version can't show; it's kept as it is."), "an entry, not a line");
    assert!(!shows(&h, NO_TAGS) && !shows(&h, NO_TAGS_HOW), "not none yet");
    assert!(shows(&h, "an entry not shown"), "the kept row says the same");
    to_markers(&mut h);
    assert!(tags(&h, "2\u{a0}tile marker lines this version can't show are kept as they are."));
    assert!(!shows(&h, NO_MARKERS));
    drop(h);
    // Alongside what is shown; lines and entries both.
    let fs = vec![
        ("groups_hl.json".to_string(), serde_json::json!({ "6": [BANKER, "bad"], "3": "x" }).to_string().into_bytes()),
        ("50_50_thl.json".to_string(), br#"{"6":["0,3,5","9,9"]}"#.to_vec()),
        ("51_50_thl.json".to_string(), br#"{"6":"x"}"#.to_vec()),
    ];
    let mut h = on_highlights("hl-unshown-mixed", PHONE, read_of(&fs));
    assert!(tags(&h, "groups_hl.json has 1\u{a0}line and an entry this version can't show; they're kept as they are."));
    assert!(shows(&h, "Banker"));
    to_markers(&mut h);
    assert!(tags(&h, "1\u{a0}tile marker line and an entry this version can't show are kept as they are."));
    assert!(shows(&h, "3203, 3205"));
    drop(h);
    let fs = vec![("51_50_thl.json".to_string(), br#"{"6":"x"}"#.to_vec())];
    let mut h = on_highlights("hl-unshown-entry", PHONE, read_of(&fs));
    to_markers(&mut h);
    assert!(tags(&h, "A tile marker entry this version can't show is kept as it is."));
    assert!(!shows(&h, NO_MARKERS));
}

/// The NPC tags' file there but unreadable says so, never "No NPC highlights yet."; a
/// too-large one too.
#[test]
fn unreadable_tags_file_never_reads_as_none() {
    for (data, why) in [(b"{not json".to_vec(), "can't be read: "), (vec![b' '; (1 << 20) + 1], "over 1 MiB, not read")] {
        let fs = vec![("groups_hl.json".to_string(), data)];
        let mut h = on_highlights("hl-tags-unreadable", PHONE, read_of(&fs));
        let line = painted(&h, TAGS_UNREADABLE);
        assert_eq!(line.len(), 1, "said");
        assert_eq!(line[0].1, theme::DANGER);
        assert!(h.query_by_label_contains(&format!("groups_hl.json: {why}")).is_some(), "with why ({why})");
        assert!(!shows(&h, NO_TAGS) && !shows(&h, NO_TAGS_HOW), "never taken for none");
        to_markers(&mut h);
        assert!(!shows(&h, TAGS_UNREADABLE) && shows(&h, NO_MARKERS), "only on its own tab");
    }
}

/// A region's markers file unreadable: the readable markers shown, and the line saying
/// some can't be read; with none readable, never "No tiles marked yet.".
#[test]
fn unreadable_marker_files_shown_with_readable_markers() {
    let mut fs = files(&[], &[("50_50_thl.json", &["0,3,5"])]);
    fs.push(("51_50_thl.json".into(), b"{not json".to_vec()));
    let mut h = on_highlights("hl-markers-unreadable", PHONE, read_of(&fs));
    assert!(!shows(&h, MARKERS_UNREADABLE), "not on NPC highlights");
    to_markers(&mut h);
    let line = painted(&h, MARKERS_UNREADABLE);
    assert_eq!(line.len(), 1);
    assert_eq!(line[0].1, theme::DANGER);
    assert!(h.query_by_label_contains("51_50_thl.json: can't be read: ").is_some(), "with why");
    assert!(shows(&h, "3203, 3205"), "the readable marker shown too");
    // Two unreadable, none readable.
    let fs = vec![("51_50_thl.json".to_string(), b"{".to_vec()), ("52_50_thl.json".to_string(), vec![b' '; (1 << 20) + 1])];
    set_read(&mut h, read_of(&fs));
    assert!(shows(&h, MARKERS_UNREADABLE));
    assert!(h.query_by_label_contains("2\u{a0}files, each listed below with why.").is_some());
    assert!(!shows(&h, NO_MARKERS), "never taken for none");
}

/// A row keeps its id by the marker it shows: the keyboard focus stays on the same marker
/// when the list scrolls (not on whatever is in that place on screen).
#[test]
fn row_focus_follows_its_marker_when_scrolled() {
    let lines: Vec<String> = (0..40).map(|i| format!("0,{i},1")).collect();
    let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
    let mut h = on_highlights("hl-row-focus", DESKTOP, read_of(&files(&[], &[("50_50_thl.json", &lines)])));
    to_markers(&mut h);
    let focused = |h: &AppHarness| h.query_all_by(|n| n.is_focused()).next().map(|n| text_of(&n));
    h.get_by_label("3205, 3201").focus();
    h.run_steps(2);
    assert_eq!(focused(&h).as_deref(), Some("3205, 3201"));
    let at = h.get_by_label("3205, 3201").rect().center();
    h.hover_at(at);
    h.event(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: vec2(0.0, -120.0), phase: egui::TouchPhase::Move, modifiers: Default::default(), source: egui::MouseWheelSource::Unknown });
    h.run_steps(4);
    let moved = h.get_by_label("3205, 3201").rect().center();
    assert!(moved.y < at.y - 20.0, "scrolled: {at:?} -> {moved:?}");
    assert_eq!(focused(&h).as_deref(), Some("3205, 3201"), "the focus stayed on its marker");
}

#[test]
fn no_account_placeholder() {
    let mut h = harness("hl-no-account", PHONE);
    wait_sync_idle(&mut h);
    let a = h.state_mut().as_mut().unwrap();
    a.ws = None;
    a.screen = Screen::Highlights;
    h.run_steps(2);
    assert!(h.query_all_by_label("No account open").count() >= 2, "the chip and the note");
    press_button(&mut h, "Choose account");
    h.run_steps(2);
    assert_eq!(app(&h).screen, Screen::Accounts);
}

#[test]
fn nav_fits_327_360_412pt() {
    let _phone = crate::ui::widgets::phone_touch_for_test();
    for w in [320.0, 327.0, 360.0, 412.0] {
        let mut h = on_highlights(&format!("hl-nav-fit-{w}"), vec2(w, 800.0), sample());
        let nav = crate::ui::widgets::panel_id_for_test(&h.ctx, "nav").and_then(|p| egui::PanelState::load(&h.ctx, p)).expect("the navigation").outer_rect;
        for (shown, name) in [("Accounts", "Accounts"), ("Swaps", "Swaps"), ("Bank", "Bank"), ("Ground", "Ground items"), ("Highlights", "Highlights"), ("⚙", "Settings")] {
            let cell = h.get_by_role_and_label(Role::Button, name).rect();
            let r = painted(&h, shown).into_iter().map(|p| p.0).find(|r| nav.contains_rect(*r)).unwrap_or_else(|| panic!("{w}: {shown:?} in the navigation {nav:?}: {:?}", painted(&h, shown)));
            assert!(cell.contains_rect(r), "{w}: {shown:?} {r:?} fits its cell {cell:?}");
            assert!(cell.right() <= w + 0.5, "{w}: {name} on screen");
        }
        // The screen's own tabs fit too, on both tabs.
        for tab in ["NPC highlights", "Tile markers"] {
            let label = tab_label(&h, tab);
            press_label(&mut h, &label);
            h.run_steps(2);
            let out = super::layout_tests::overflows(&h, &format!("highlights {tab}"));
            assert!(out.is_empty(), "{w}: {}", out.join("\n"));
        }
    }
}

#[test]
fn desktop_top_bar_six_tabs_one_row() {
    for size in [DESKTOP, vec2(1024.0, 768.0)] {
        let mut h = on_highlights(&format!("hl-top-bar-{}", size.x), size, sample());
        let tabs: Vec<Rect> = ["Accounts", "Swaps", "Bank", "Ground items", "Highlights", "Settings"].iter().map(|l| h.get_by_label(l).rect()).collect();
        for t in &tabs {
            assert!((t.top() - tabs[0].top()).abs() < 0.5, "{size:?}: one row of tabs: {tabs:?}");
        }
        assert!((tabs[4].left() - tabs[3].right()).abs() < 0.5 && (tabs[5].left() - tabs[4].right()).abs() < 0.5, "{size:?}: Highlights between Ground items and the gear");
        let save = h.get_by_role_and_label(Role::Button, "Save").rect();
        assert!(save.center().y > tabs[0].top() && save.center().y < tabs[0].bottom(), "{size:?}: the session bar in the tabs' row: {save:?}");
        assert!(toggled(&h, "Highlights"), "{size:?}: selected while it shows");
        h.state_mut().as_mut().unwrap().screen = Screen::Swaps;
        h.run_steps(2);
        assert!(!toggled(&h, "Highlights"));
    }
}

fn toggled(h: &AppHarness, label: &str) -> bool {
    h.get_by_label(label).accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
}

#[test]
fn tapping_a_marker_selects_it_and_back_lets_go() {
    let mut h = on_highlights("hl-select", DESKTOP, sample());
    to_markers(&mut h);
    assert!(!toggled(&h, "3210, 3200"));
    press_label(&mut h, "3210, 3200");
    h.run_steps(2);
    assert!(toggled(&h, "3210, 3200"), "the tapped row is selected");
    // Markers are in file order: 45_51's first.
    assert_eq!(app(&h).highlights.selected_for_test().as_deref(), Some("50_50_thl.json|1,10,0"), "known by its key");
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    assert!(!toggled(&h, "3210, 3200"), "Escape lets it go first");
    assert_eq!(app(&h).screen, Screen::Highlights, "and stays");
    // Another tab lets it go: Back mustn't be spent on a selection out of sight.
    press_label(&mut h, "3210, 3200");
    h.run_steps(2);
    let tags = tab_label(&h, "NPC highlights");
    press_label(&mut h, &tags);
    h.run_steps(2);
    assert_eq!(app(&h).highlights.selected_for_test(), None, "let go on another tab");
    to_markers(&mut h);
    // A new read keeps the selection while its marker is there (it is known by its key),
    // and drops it when the marker is gone.
    press_label(&mut h, "3210, 3200");
    h.run_steps(2);
    set_read(&mut h, sample());
    assert!(toggled(&h, "3210, 3200"), "still there: still selected");
    set_read(&mut h, read_of(&files(&[], &[("45_51_thl.json", &["0,54,18"])])));
    assert_eq!(app(&h).highlights.selected_for_test(), None);
}

/// UI-1: the selected marker's second line (its floor) reads at AA on the selected fill.
#[test]
fn selected_marker_row_reads_at_aa() {
    let mut h = on_highlights("hl-select-ink", DESKTOP, sample());
    to_markers(&mut h);
    press_label(&mut h, "3210, 3200");
    h.remove_cursor();
    h.run_steps(2);
    assert!(toggled(&h, "3210, 3200"));
    let area = h.get_by_label("3210, 3200").rect();
    super::visual_tests::assert_text_reads_on(&h, area, crate::ui::theme::SELECTED_FILL, "the selected marker");
}

/// The grouping is made once for a read and kept while the list shows; another read
/// (the folder read again) is grouped again.
#[test]
fn grouping_kept_while_shown() {
    let mut h = on_highlights("hl-cache", PHONE, sample());
    to_markers(&mut h);
    let n = app(&h).highlights.places_for_test().groupings();
    h.run_steps(10);
    assert_eq!(app(&h).highlights.places_for_test().groupings(), n, "not regrouped frame to frame");
    set_read(&mut h, sample());
    assert_eq!(app(&h).highlights.places_for_test().groupings(), n + 1, "a new read is grouped again");
}

#[test]
fn ctrl_f_focuses_highlights_search() {
    let mut h = on_highlights("hl-ctrl-f", DESKTOP, sample());
    let focused = |h: &AppHarness| h.query_all_by_role(Role::TextInput).any(|n| n.accesskit_node().is_focused());
    assert!(!focused(&h));
    ctrl(&mut h, egui::Key::F);
    assert!(focused(&h), "Ctrl+F focuses the search");
}

// ---- The map -------------------------------------------------------------------

/// The made-up game cache the map is drawn from in these tests.
const PICTURES: u32 = 7;
/// The regions [`pictures`] has: around the markers of [`sample`] and [`shot_read`].
const PICTURE_RX: std::ops::RangeInclusive<u8> = 42..=54;
const PICTURE_RY: std::ops::RangeInclusive<u8> = 46..=54;

/// A region's terrain file (never real data): the ground floor all underlay, in a checker
/// of 8-tile squares of underlays 0 and 1 shifted per region; the floors above empty (as
/// `osrs_map::testutil::terrain` writes it, without its per-tile search).
fn checker_terrain(rx: u8, ry: u8) -> Vec<u8> {
    let mut out = Vec::new();
    for plane in 0..4usize {
        for x in 0..64usize {
            for y in 0..64usize {
                if plane > 0 {
                    out.extend(0u16.to_be_bytes());
                    continue;
                }
                let underlay = ((x / 8 + y / 8 + usize::from(rx) + usize::from(ry)) % 2) as u16;
                out.extend((underlay + 82).to_be_bytes());
                out.extend(1u16.to_be_bytes());
                out.push(7);
            }
        }
    }
    out
}

/// An in-memory OpenRS2 (synthetic data only) with cache [`PICTURES`]: the made-up
/// definitions and the regions of [`PICTURE_RX`] × [`PICTURE_RY`].
fn pictures() -> Arc<FakeFetch> {
    let regions: Vec<FakeRegion> =
        PICTURE_RX.flat_map(|rx| PICTURE_RY.map(move |ry| fake_region_files(rx, ry, &checker_terrain(rx, ry), &locs(&[])))).collect();
    let fetch = Arc::new(FakeFetch::new());
    fetch.add_cache(PICTURES, &def_groups(), &regions);
    fetch
}

/// The newest game cache, as the menus' weekly check would say.
fn newest(id: Option<u32>) -> Newest {
    Arc::new(move || id)
}

/// A [`FakeFetch`] whose index-5 group requests (the regions) are listed, and with a
/// gate, wait at it first.
struct Watched {
    inner: Arc<FakeFetch>,
    asked: std::sync::Mutex<Vec<u32>>,
    gate: Option<&'static crate::test_support::Gate>,
    /// Region requests let by before the gate holds them.
    free: usize,
}

impl Watched {
    fn new(inner: Arc<FakeFetch>, gate: Option<&'static crate::test_support::Gate>) -> Arc<Watched> {
        Arc::new(Watched { inner, asked: std::sync::Mutex::new(Vec::new()), gate, free: 0 })
    }

    /// The first `free` region requests let by, the next held at `gate`.
    fn gated_after(inner: Arc<FakeFetch>, gate: &'static crate::test_support::Gate, free: usize) -> Arc<Watched> {
        Arc::new(Watched { inner, asked: std::sync::Mutex::new(Vec::new()), gate: Some(gate), free })
    }

    /// The regions asked for, in order.
    fn regions(&self) -> Vec<(u8, u8)> {
        self.asked.lock().unwrap().iter().map(|&g| ((g >> 8) as u8, g as u8)).collect()
    }
}

impl osrs_map::Fetch for Watched {
    fn reference_table(&self, cache: u32, index: u32) -> Result<Vec<u8>, osrs_js5::Js5Error> {
        self.inner.reference_table(cache, index)
    }

    fn group(&self, cache: u32, index: u32, g: &osrs_js5::GroupInfo) -> Result<Vec<u8>, osrs_js5::Js5Error> {
        if index == 5 {
            let n = {
                let mut asked = self.asked.lock().unwrap();
                asked.push(g.id);
                asked.len()
            };
            if let Some(gate) = self.gate.filter(|_| n > self.free) {
                gate.pass();
            }
        }
        self.inner.group(cache, index, g)
    }
}

/// The folder this test's map keeps its files in.
fn tiles_dir(tag: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("bankstander-hl-map-{tag}-{}", std::process::id()))
}

/// The map drawn from `fetch`, its files in a folder of this test's own, the newest cache
/// unknown.
fn use_tiles(h: &mut AppHarness, tag: &str, fetch: Arc<dyn osrs_map::Fetch>) {
    use_tiles_with(h, tag, fetch, newest(None));
}

/// The map drawn from `fetch`, the newest cache from `newest`.
fn use_tiles_with(h: &mut AppHarness, tag: &str, fetch: Arc<dyn osrs_map::Fetch>, newest: Newest) {
    let dir = tiles_dir(tag);
    let _ = std::fs::remove_dir_all(&dir);
    h.state_mut().as_mut().unwrap().drawn_map = DrawnMap::new(&dir, fetch, newest);
}

/// The map drawn from [`pictures`], cache [`PICTURES`] the newest.
fn use_pictures(h: &mut AppHarness, tag: &str) {
    use_tiles_with(h, tag, pictures(), newest(Some(PICTURES)));
}

/// The app at `size` on Tile markers, its map drawn from `fetch` (the newest cache
/// unknown).
fn on_map(tag: &str, size: egui::Vec2, read: Read, fetch: Arc<dyn osrs_map::Fetch>) -> AppHarness {
    on_map_with(tag, size, read, fetch, newest(None))
}

fn on_map_with(tag: &str, size: egui::Vec2, read: Read, fetch: Arc<dyn osrs_map::Fetch>, newest: Newest) -> AppHarness {
    let mut h = on_highlights(tag, size, read);
    use_tiles_with(&mut h, tag, fetch, newest);
    to_markers(&mut h);
    h
}

/// The app at `size` on Tile markers, its map drawn from [`pictures`].
fn on_pictures(tag: &str, size: egui::Vec2, read: Read) -> AppHarness {
    on_map_with(tag, size, read, pictures(), newest(Some(PICTURES)))
}

fn view(h: &AppHarness) -> MapView {
    app(h).highlights.map_for_test()
}

fn map_rect(h: &AppHarness) -> Rect {
    h.get_by_label("Map").rect()
}

fn map_shown(h: &AppHarness) -> bool {
    h.query_by_label("Map").is_some()
}

/// Steps until `text` is painted (or isn't, with `shown` false).
fn step_until_painted(h: &mut AppHarness, text: &str, shown: bool) {
    crate::test_support::wait_until(&format!("{text:?} painted: {shown}"), || {
        h.run_steps(1);
        shows(h, text) == shown
    });
}

/// Steps until the map has nothing left to open, fetch, draw or upload (a region shows
/// as soon as part of it is in: the review PNGs want it whole), then past
/// [`STRIP_SETTLE`], so that any strip its regions call for shows (and none checked
/// absent could still come).
pub(super) fn settle_map(h: &mut AppHarness) {
    crate::test_support::wait_until("the map settled", || {
        h.run_steps(1);
        !app(h).drawn_map.busy()
    });
    let idle = now(h);
    while now(h) < idle + STRIP_SETTLE + 0.2 {
        h.run_steps(1);
    }
}

/// The last frame's rects outlined in the markers' cyan.
fn marker_rects(h: &AppHarness) -> Vec<Rect> {
    fn walk(s: &egui::Shape, out: &mut Vec<Rect>) {
        match s {
            egui::Shape::Rect(r) if r.stroke.color == egui::Color32::from_rgb(0, 255, 255) => out.push(r.rect),
            egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    for cs in &h.output().shapes {
        walk(&cs.shape, &mut out);
    }
    out
}

/// The last frame's lines of `colour` inside `within`, and its meshes with a texture
/// other than the fonts'.
fn lines_and_pictures(h: &AppHarness, colour: egui::Color32, within: Rect) -> (usize, usize) {
    fn walk(s: &egui::Shape, colour: egui::Color32, within: Rect, out: &mut (usize, usize)) {
        match s {
            egui::Shape::LineSegment { points, stroke } if stroke.color == colour && within.expand(1.0).contains(points[0]) => out.0 += 1,
            egui::Shape::Mesh(m) if m.texture_id != egui::TextureId::default() => out.1 += 1,
            egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, colour, within, out)),
            _ => {}
        }
    }
    let mut out = (0, 0);
    for cs in &h.output().shapes {
        walk(&cs.shape, colour, within, &mut out);
    }
    out
}

#[test]
fn tap_marker_opens_map_on_it() {
    let mut h = on_pictures("hl-map-open", PHONE, sample());
    assert!(!map_shown(&h), "a phone's list has no map beside it");
    press_label(&mut h, "3210, 3200");
    h.run_steps(2);
    assert!(map_shown(&h), "the tap opened the map page");
    assert!(h.query_by_role_and_label(Role::Button, "Back to tile markers").is_some());
    assert!(h.query_by_label("3203, 3205").is_none(), "the list is not drawn under the page");
    let v = view(&h);
    assert_eq!((v.centre, v.plane, v.ppt), (egui::pos2(3210.5, 3200.5), 1, OPEN_PPT), "centred on the marker, on its floor");
    assert!(shows(&h, "Around 3232, 3232"), "the title is its place");
    assert!(shows(&h, "3210, 3200 \u{b7} Floor 1"), "with its position and floor below");
    // The marker is drawn in the map's middle, outlined (selected) and filled (its floor).
    let r = map_rect(&h);
    assert!(marker_rects(&h).iter().any(|m| m.contains(r.center()) && (m.width() - OPEN_PPT).abs() < 1.0), "{:?}", marker_rects(&h));
}

#[test]
fn back_and_escape_close_map_page() {
    let lines: Vec<String> = (0..40).map(|i| format!("0,{i},1")).collect();
    let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
    let mut h = on_map("hl-map-back", PHONE, read_of(&files(&[], &[("50_50_thl.json", &lines)])), no_network());
    super::bring_into_view(&mut h, "3230, 3201");
    h.run_steps(2);
    let before = h.get_by_label("3230, 3201").rect();
    assert!(h.query_by_label("3200, 3201").is_none(), "scrolled down the list");
    press_label(&mut h, "3230, 3201");
    h.run_steps(2);
    assert!(map_shown(&h));
    press_button(&mut h, "Back to tile markers");
    h.run_steps(2);
    assert!(!map_shown(&h), "Back closed the map page");
    assert_eq!(app(&h).screen, Screen::Highlights);
    assert_eq!(h.get_by_label("3230, 3201").rect(), before, "the list kept its scroll");
    assert!(toggled(&h, "3230, 3201"), "and its selection");
    press_label(&mut h, "3230, 3201");
    h.run_steps(2);
    assert!(map_shown(&h));
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    assert!(!map_shown(&h), "Escape closed it");
    assert_eq!(h.get_by_label("3230, 3201").rect(), before);
    assert!(toggled(&h, "3230, 3201"));
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    assert!(!toggled(&h, "3230, 3201"), "the next Escape lets the marker go");
    assert_eq!(app(&h).screen, Screen::Highlights);
}

#[test]
fn desktop_row_centres_map() {
    let mut h = on_pictures("hl-map-desktop", DESKTOP, sample());
    assert!(map_shown(&h), "the map beside the list");
    let r = map_rect(&h);
    assert!((360.0..=421.0).contains(&r.left()), "the list is 360 to 420 pt wide: {r:?}");
    assert!(h.get_by_label("3203, 3205").rect().right() <= r.left(), "the list at the map's left");
    assert!(h.query_by_role_and_label(Role::Button, "Back to tile markers").is_none());
    // Nothing picked: the first place's first marker.
    assert_eq!(view(&h).centre, egui::pos2(2934.5, 3282.5));
    assert!(shows(&h, "Around 2912, 3296"));
    press_label(&mut h, "3210, 3200");
    h.run_steps(2);
    let v = view(&h);
    assert_eq!((v.centre, v.plane), (egui::pos2(3210.5, 3200.5), 1), "a picked row centres the map, on its floor");
    assert!(map_shown(&h) && toggled(&h, "3210, 3200"), "the list stays, the row selected");
    assert!(shows(&h, "Around 3232, 3232") && shows(&h, "3210, 3200 \u{b7} Floor 1"));
    // NPC highlights: no map.
    let tags = tab_label(&h, "NPC highlights");
    press_label(&mut h, &tags);
    h.run_steps(2);
    assert!(!map_shown(&h));
    // No markers: the hint where the map would be.
    set_read(&mut h, read_of(&files(&[BANKER], &[])));
    to_markers(&mut h);
    assert!(!map_shown(&h));
    assert!(shows(&h, MAP_HINT));
    assert!(shows(&h, NO_MARKERS));
}

#[test]
fn wheel_zooms_drag_pans_hover_shows_position() {
    let mut h = on_pictures("hl-map-input", DESKTOP, sample());
    let r = map_rect(&h);
    let at = r.center() + vec2(60.0, -40.0);
    h.hover_at(at);
    h.run_steps(2);
    let v0 = view(&h);
    let t = tile_at(&v0, r, at);
    assert!(shows(&h, &format!("{}, {}", t.x, t.y)), "the hovered tile's position shows");
    let w0 = to_world(&v0, r, at);
    h.event(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: vec2(0.0, 120.0), phase: egui::TouchPhase::Move, modifiers: Default::default(), source: egui::MouseWheelSource::Unknown });
    h.run_steps(12);
    let v1 = view(&h);
    assert!(v1.ppt > v0.ppt * 1.2, "the wheel zoomed in: {} -> {}", v0.ppt, v1.ppt);
    assert!((to_world(&v1, r, at) - w0).length() < 0.05, "about the pointer");
    super::bank_tests::drag(&mut h, at, at + vec2(-100.0, 50.0));
    let v2 = view(&h);
    let moved = to_screen(&v2, r, w0);
    assert!((moved - (at + vec2(-100.0, 50.0))).length() < 1.5, "the drag panned with the pointer: {moved:?}");
    // The drag gave the map the keyboard: - zooms out, an arrow pans.
    h.key_press(egui::Key::Minus);
    h.run_steps(2);
    assert!(view(&h).ppt < v2.ppt, "- zooms out");
    let before = view(&h).centre;
    h.key_press(egui::Key::ArrowRight);
    h.run_steps(2);
    assert!(view(&h).centre.x > before.x, "→ looks east");
    // The ± buttons.
    let ppt = view(&h).ppt;
    press_button(&mut h, "Zoom in");
    h.run_steps(2);
    assert!(view(&h).ppt > ppt);
    assert!(h.get_by_role_and_label(Role::Button, "Zoom in").rect().width() >= 44.0);
}

/// On the phone the ± buttons are full touch targets (48 dp), apart; on the desktop
/// they stay 44 pt.
#[test]
fn zoom_buttons_are_touch_sized_on_the_phone() {
    let _phone = crate::ui::widgets::phone_touch_for_test();
    let mut h = on_pictures("hl-map-zoom-touch", PHONE, sample());
    press_label(&mut h, "3203, 3205");
    h.run_steps(2);
    let (zin, zout) = (h.get_by_role_and_label(Role::Button, "Zoom in").rect(), h.get_by_role_and_label(Role::Button, "Zoom out").rect());
    for r in [zin, zout] {
        assert!(r.width() >= theme::TOUCH && r.height() >= theme::TOUCH, "{r:?}");
    }
    assert!(!zin.intersects(zout.shrink(0.5)), "apart: {zin:?} {zout:?}");
    assert!(map_rect(&h).contains_rect(zin) && map_rect(&h).contains_rect(zout), "inside the map");
}

/// The map drawn from the game's data: no strip, the pictures over the plain fill, the
/// markers over them.
#[test]
fn drawn_region_has_no_strip() {
    let mut h = on_pictures("hl-map-drawn", PHONE, sample());
    press_label(&mut h, "3203, 3205");
    settle_map(&mut h);
    assert!(map_shown(&h), "the map node shows");
    for strip in [OLDER_STRIP, OFFLINE_STRIP, NO_PICTURE_STRIP, LOADING_STRIP] {
        assert!(!shows(&h, strip), "no strip: {strip:?} shows");
    }
    let r = map_rect(&h);
    // Inside the map's edge (the floor switch's line runs along it).
    let (lines, pictures) = lines_and_pictures(&h, theme::BORDER, r.shrink(4.0));
    assert!(pictures > 0, "the map is drawn");
    assert_eq!(lines, 0, "no grid of the plain map");
    assert!(marker_rects(&h).iter().any(|m| m.contains(r.center())), "the markers over it");
}

/// Review focus 2: a newer game cache whose definitions don't decode (an opcode this app
/// doesn't know): the map is drawn from the last good one, and the strip says so.
#[test]
fn older_version_strip_shows() {
    let tag = "hl-map-older";
    let fetch = pictures();
    let mut h = on_map_with(tag, PHONE, sample(), fetch.clone(), newest(Some(PICTURES + 1)));
    // Cache 7 drawn before (kept on disk); cache 8's overlays don't decode.
    osrs_map::Store::new(&tiles_dir(tag), fetch.clone()).versions(Some(PICTURES)).unwrap();
    let mut odd = def_groups();
    odd.config.groups[1].files = vec![0];
    odd.overlays = vec![9, 0];
    fetch.add_cache(PICTURES + 1, &odd, &[]);
    press_label(&mut h, "3203, 3205");
    step_until_painted(&mut h, OLDER_STRIP, true);
    settle_map(&mut h);
    assert!(shows(&h, OLDER_STRIP), "still said once drawn");
    let r = map_rect(&h);
    assert!(r.contains_rect(painted(&h, OLDER_STRIP)[0].0), "the strip is over the map");
    assert!(lines_and_pictures(&h, theme::BORDER, r).1 > 0, "drawn from the older version");
    assert!(!shows(&h, OFFLINE_STRIP) && !shows(&h, NO_PICTURE_STRIP));
}

#[test]
fn offline_strip_unchanged() {
    let mut h = on_map("hl-map-offline", PHONE, sample(), no_network());
    press_label(&mut h, "3203, 3205");
    step_until_painted(&mut h, OFFLINE_STRIP, true);
    let r = map_rect(&h);
    let strip = painted(&h, OFFLINE_STRIP)[0].0;
    assert!(r.contains_rect(strip), "the strip is over the map: {strip:?} in {r:?}");
    assert!(!shows(&h, NO_PICTURE_STRIP), "offline is not no picture");
    assert!(!shows(&h, OLDER_STRIP), "offline is not an older version");
    settle_map(&mut h);
    let (lines, pictures) = lines_and_pictures(&h, theme::BORDER, r);
    assert!(lines > 10, "a grid on the plain background: {lines} lines");
    assert_eq!(pictures, 0);
    assert!(marker_rects(&h).iter().any(|m| m.contains(r.center())), "the markers are drawn anyway");
}

/// Offline, the map keeps asking: a repaint about 30 s on, when the pictures are asked for
/// again (and come back with the network), with no input meanwhile.
#[test]
fn offline_map_asks_again_after_30s() {
    let mut h = on_map("hl-map-retry", PHONE, sample(), no_network());
    press_label(&mut h, "3203, 3205");
    step_until_painted(&mut h, OFFLINE_STRIP, true);
    settle_map(&mut h);
    let delay = h.output().viewport_output[&egui::ViewportId::ROOT].repaint_delay;
    // At most: other tests' native text requests (a global) may ask for sooner.
    assert!(delay <= std::time::Duration::from_secs(31), "asked again within about 30 s: {delay:?}");
}

/// Review focus 5: a region not in the game's map data (open sea): "no map picture", a
/// grid, never offline.
#[test]
fn missing_region_says_no_picture() {
    let fetch = Arc::new(FakeFetch::new());
    fetch.add_cache(PICTURES, &def_groups(), &[]);
    let mut h = on_map_with("hl-map-none", PHONE, sample(), fetch, newest(Some(PICTURES)));
    press_label(&mut h, "3203, 3205");
    step_until_painted(&mut h, NO_PICTURE_STRIP, true);
    settle_map(&mut h);
    assert!(!shows(&h, OFFLINE_STRIP), "no picture is not offline");
    assert!(!shows(&h, OLDER_STRIP));
    let r = map_rect(&h);
    assert!(lines_and_pictures(&h, theme::BORDER, r).0 > 10, "a grid where the pictures would be");
    assert!(!marker_rects(&h).is_empty());
}

#[test]
fn loading_while_pending() {
    static GATE: crate::test_support::Gate = crate::test_support::Gate::new();
    let fetch = Watched::new(pictures(), Some(&GATE));
    let mut h = on_map_with("hl-map-loading", PHONE, sample(), fetch.clone(), newest(Some(PICTURES)));
    press_label(&mut h, "3203, 3205");
    step_until_painted(&mut h, LOADING_STRIP, true);
    assert!(!shows(&h, OFFLINE_STRIP) && !shows(&h, NO_PICTURE_STRIP), "loading is neither offline nor no picture");
    assert!(!marker_rects(&h).is_empty(), "the markers are drawn meanwhile");
    // The versions' first open held at the gate (its probe region asked for): no job can
    // end, and no region is asked for before the versions are open, so nothing but the
    // map itself could ask for a frame.
    crate::test_support::wait_until("the versions' open held at the gate", || !fetch.regions().is_empty());
    // A repaint a job asked for before they were held is past after two frames.
    h.run_steps(2);
    // No frame after frame while it waits: the workers ask for a repaint when it is done.
    for i in 0..8 {
        h.run_steps(1);
        let delay = h.output().viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        assert!(delay > std::time::Duration::ZERO, "no repaint asked for while loading (frame {i}: {delay:?})");
    }
    assert!(shows(&h, LOADING_STRIP));
    GATE.open();
    // The workers ask for the repaint themselves: no frame is run until they have.
    crate::test_support::wait_until("a repaint asked for once a region is in", || h.ctx.has_requested_repaint());
    step_until_painted(&mut h, LOADING_STRIP, false);
    settle_map(&mut h);
    let r = map_rect(&h);
    assert!(lines_and_pictures(&h, theme::BORDER, r).1 > 0, "the pictures are drawn");
    assert!(!shows(&h, OFFLINE_STRIP) && !shows(&h, NO_PICTURE_STRIP));
}

/// A [`FakeFetch`] whose regions east of `from_rx` (and it) wait at `gate` first: those
/// regions stay loading until the test opens it.
struct HeldEast {
    inner: Arc<FakeFetch>,
    from_rx: u8,
    gate: &'static crate::test_support::Gate,
}

impl osrs_map::Fetch for HeldEast {
    fn reference_table(&self, cache: u32, index: u32) -> Result<Vec<u8>, osrs_js5::Js5Error> {
        self.inner.reference_table(cache, index)
    }

    fn group(&self, cache: u32, index: u32, g: &osrs_js5::GroupInfo) -> Result<Vec<u8>, osrs_js5::Js5Error> {
        if index == 5 && (g.id >> 8) as u8 >= self.from_rx {
            self.gate.pass();
        }
        self.inner.group(cache, index, g)
    }
}

/// The map looks at `centre`, at `ppt` points a tile, on the ground floor.
fn set_view(h: &mut AppHarness, centre: egui::Pos2, ppt: f32) {
    h.state_mut().as_mut().unwrap().highlights.set_map_for_test(MapView { centre, plane: 0, ppt });
}

/// The last frame's time (egui's, stepped a tenth of a second a frame by the harness).
fn now(h: &AppHarness) -> f64 {
    h.ctx.input(|i| i.time)
}

/// Whether the last frame drew any part of the map's pictures.
fn drawn(h: &AppHarness) -> bool {
    lines_and_pictures(h, theme::BORDER, map_rect(h)).1 > 0
}

/// Panning from a drawn part of the map onto regions still loading: no "Loading map…" at
/// any frame, however long they take (they are the plain fill and grid meanwhile).
#[test]
fn panning_onto_unloaded_regions_shows_no_loading_strip() {
    static GATE: crate::test_support::Gate = crate::test_support::Gate::new();
    let fetch = Arc::new(HeldEast { inner: pictures(), from_rx: 53, gate: &GATE });
    let mut h = on_map_with("hl-map-pan-loading", PHONE, sample(), fetch, newest(Some(PICTURES)));
    press_label(&mut h, "3203, 3205");
    // Regions 51 and 52 (x 3264 to 3392): 3285 to 3375 in view, region 53 not.
    set_view(&mut h, egui::pos2(3330.0, 3205.0), 4.0);
    crate::test_support::wait_until("regions 51 and 52 drawn", || {
        h.run_steps(1);
        drawn(&h)
    });
    // 20 tiles east: region 53 (held) comes into view, most of the drawn part stays.
    let r = map_rect(&h);
    let pan = vec2(20.0 * 4.0, 0.0);
    super::bank_tests::drag(&mut h, r.center() + pan / 2.0, r.center() - pan / 2.0);
    assert!(view(&h).centre.x > 3345.0, "panned east: {:?}", view(&h).centre);
    assert!(regions_in_view(&view(&h), map_rect(&h), centre_bounds(&[])).iter().any(|&(rx, _)| rx == 53), "region 53 in view");
    assert!(!shows(&h, LOADING_STRIP), "no loading strip right after the pan");
    // 3 s, twice the loading strip's delay.
    for _ in 0..30 {
        h.run_steps(1);
        assert!(!shows(&h, LOADING_STRIP), "no loading strip while part of the map is drawn (at {:.2} s)", now(&h));
        assert!(drawn(&h), "the drawn part stays");
    }
    assert!(app(&h).drawn_map.busy(), "region 53 still loading");
    GATE.open();
    settle_map(&mut h);
    assert!(!shows(&h, LOADING_STRIP));
}

/// A fresh map with nothing drawn yet (its regions held): no strip for the first 1.5 s,
/// then "Loading map…" (a repaint asked for when it is due), gone the frame a picture is.
#[test]
fn nothing_drawn_shows_loading_after_the_delay() {
    static GATE: crate::test_support::Gate = crate::test_support::Gate::new();
    let mut h = on_map_with("hl-map-loading-delay", PHONE, sample(), Watched::new(pictures(), Some(&GATE)), newest(Some(PICTURES)));
    // The row tapped a frame at a time: the map first shows in the frame at `opened`.
    let at = bring_into_view(&mut h, "3203, 3205").center();
    h.hover_at(at);
    h.run_steps(1);
    for pressed in [true, false] {
        if !map_shown(&h) {
            h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() });
            h.run_steps(1);
        }
    }
    while !map_shown(&h) {
        h.run_steps(1);
    }
    let opened = now(&h);
    assert!(!shows(&h, LOADING_STRIP), "no strip as the map opens");
    let delay = h.output().viewport_output[&egui::ViewportId::ROOT].repaint_delay;
    assert!(delay <= std::time::Duration::from_millis(1500), "a repaint asked for when the strip is due: {delay:?}");
    while now(&h) < opened + 1.5 - 1e-6 {
        assert!(!shows(&h, LOADING_STRIP), "no loading strip {:.2} s after opening", now(&h) - opened);
        h.run_steps(1);
    }
    assert!(shows(&h, LOADING_STRIP), "loading said 1.5 s after opening with nothing drawn");
    assert!(!drawn(&h));
    GATE.open();
    crate::test_support::wait_until("a picture drawn", || {
        h.run_steps(1);
        drawn(&h) || !shows(&h, LOADING_STRIP)
    });
    assert!(drawn(&h) && !shows(&h, LOADING_STRIP), "the strip goes the frame a picture is drawn");
}

/// A failure strip (here no picture, for a region not in the game's map data) shows only
/// once its cause has lasted a second, and stays a second after: panning back and forth
/// quicker than that shows nothing.
#[test]
fn failure_strip_does_not_blink() {
    let mut h = on_pictures("hl-map-no-blink", PHONE, sample());
    press_label(&mut h, "3203, 3205");
    settle_map(&mut h);
    let drawn_at = view(&h).centre;
    // Region 56 has no picture: learnt once, then known at once.
    let sea = egui::pos2(56.0 * 64.0 + 32.0, 3205.0);
    set_view(&mut h, sea, OPEN_PPT);
    step_until_painted(&mut h, NO_PICTURE_STRIP, true);
    // Every region there known (the workers done, in real time) before anything is timed
    // in the harness's frames: what follows depends only on the strips' own timing.
    settle_map(&mut h);
    set_view(&mut h, drawn_at, OPEN_PPT);
    step_until_painted(&mut h, NO_PICTURE_STRIP, false);
    settle_map(&mut h);
    // Back and forth, half a second at each.
    for _ in 0..4 {
        for at in [sea, drawn_at] {
            set_view(&mut h, at, OPEN_PPT);
            for _ in 0..5 {
                h.run_steps(1);
                assert!(!shows(&h, NO_PICTURE_STRIP), "no strip for a cause shorter than a second");
            }
        }
    }
    // Held: shown from a second on.
    set_view(&mut h, sea, OPEN_PPT);
    h.run_steps(1);
    let from = now(&h);
    while !shows(&h, NO_PICTURE_STRIP) {
        assert!(now(&h) - from < 2.0, "no picture said once it lasts");
        h.run_steps(1);
    }
    let after = now(&h) - from;
    assert!((1.0..1.3).contains(&after), "shown a second after its cause began: {after:.2} s");
    // Cause gone: kept a second more.
    set_view(&mut h, drawn_at, OPEN_PPT);
    h.run_steps(1);
    let from = now(&h);
    while shows(&h, NO_PICTURE_STRIP) {
        assert!(now(&h) - from < 2.0, "the strip goes once its cause is over");
        h.run_steps(1);
    }
    let after = now(&h) - from;
    assert!((1.0..1.3).contains(&after), "kept a second after its cause ended: {after:.2} s");
}

/// A [`FakeFetch`] whose regions wait at `gate`, then fail as offline: a slow network
/// that goes away.
struct SlowOffline {
    inner: Arc<FakeFetch>,
    gate: &'static crate::test_support::Gate,
}

impl osrs_map::Fetch for SlowOffline {
    fn reference_table(&self, cache: u32, index: u32) -> Result<Vec<u8>, osrs_js5::Js5Error> {
        self.inner.reference_table(cache, index)
    }

    fn group(&self, cache: u32, index: u32, g: &osrs_js5::GroupInfo) -> Result<Vec<u8>, osrs_js5::Js5Error> {
        if index == 5 {
            self.gate.pass();
            return Err(osrs_js5::Js5Error::Http("no network".into()));
        }
        self.inner.group(cache, index, g)
    }
}

/// A slow first open that then fails offline: "Loading map…" stays until the offline
/// strip takes over, the same frame, with no frame of neither (nor of both).
#[test]
fn loading_hands_over_to_offline_without_a_gap() {
    static GATE: crate::test_support::Gate = crate::test_support::Gate::new();
    let fetch = Arc::new(SlowOffline { inner: pictures(), gate: &GATE });
    let mut h = on_map_with("hl-map-handover", PHONE, sample(), fetch, newest(Some(PICTURES)));
    press_label(&mut h, "3203, 3205");
    step_until_painted(&mut h, LOADING_STRIP, true);
    GATE.open();
    let from = now(&h);
    // The failures come from the map's workers, in real time: bounded in real time, not in
    // the harness's frames (a tenth of a second each, however slow the machine).
    crate::test_support::wait_until("offline said once the regions fail", || {
        h.run_steps(1);
        let (loading, offline) = (shows(&h, LOADING_STRIP), shows(&h, OFFLINE_STRIP));
        assert!(loading != offline, "one strip at a time, never none (loading {loading}, offline {offline}) at {:.2} s", now(&h) - from);
        offline
    });
    // Steady after.
    for _ in 0..15 {
        h.run_steps(1);
        assert!(shows(&h, OFFLINE_STRIP) && !shows(&h, LOADING_STRIP));
    }
}

/// The map left with a strip shown, or one due, and opened again: no strip at once; it
/// takes its full second again.
#[test]
fn reopened_map_settles_its_strips_afresh() {
    let mut h = on_map("hl-map-reopen", PHONE, sample(), no_network());
    press_label(&mut h, "3203, 3205");
    step_until_painted(&mut h, OFFLINE_STRIP, true);
    settle_map(&mut h);
    // Out and back in: no strip at once.
    fn reopen(h: &mut AppHarness) -> f64 {
        press_button(h, "Back to tile markers");
        h.run_steps(2);
        assert!(!map_shown(h), "the map page closed");
        // A while on the list.
        h.run_steps(20);
        press_label(h, "3203, 3205");
        while !map_shown(h) {
            h.run_steps(1);
        }
        assert!(!shows(h, OFFLINE_STRIP), "no strip as the map opens again");
        // Offline already known (it is asked again only after 30 s): nothing for a worker
        // to do, so the strip's second below is the strip's own timing alone. Those 30 s
        // are real time (the backoff reads the clock, not the harness's frames): this
        // holds while less than that passes between the first strip and here, a few dozen
        // frames, which only a machine stalled for half a minute would miss. A clock of
        // its own for the backoff would be the fix, for this one check: not worth it.
        assert!(!app(h).drawn_map.busy(), "the map waits on no worker as it opens again");
        now(h)
    }
    // Shown a second after opening, not before.
    fn a_second_on(h: &mut AppHarness, opened: f64) {
        while !shows(h, OFFLINE_STRIP) {
            assert!(now(h) - opened < 2.0, "offline said again");
            h.run_steps(1);
        }
        let after = now(h) - opened;
        assert!((1.0..1.3).contains(&after), "a second after it opened again: {after:.2} s");
    }
    // Left with the strip shown.
    let opened = reopen(&mut h);
    a_second_on(&mut h, opened);
    // Left with it due in half a second.
    reopen(&mut h);
    for _ in 0..5 {
        h.run_steps(1);
        assert!(!shows(&h, OFFLINE_STRIP));
    }
    let opened = reopen(&mut h);
    a_second_on(&mut h, opened);
}

/// Leaving the map (here for Settings) drops the region requests queued for it unmade:
/// only those already out are made, and what they bring is taken in off screen.
#[test]
fn leaving_the_map_drops_its_queued_requests() {
    static GATE: crate::test_support::Gate = crate::test_support::Gate::new();
    let tag = "hl-map-leave";
    let fetch = Watched::new(pictures(), Some(&GATE));
    let mut h = on_map_with(tag, PHONE, sample(), fetch.clone(), newest(Some(PICTURES)));
    // The versions on disk (with the probe, 50_50): only the other regions are asked for.
    osrs_map::Store::new(&tiles_dir(tag), pictures()).versions(Some(PICTURES)).unwrap();
    press_label(&mut h, "3203, 3205");
    crate::test_support::wait_until("both fetch workers held, more queued", || {
        h.run_steps(1);
        fetch.regions().len() == 2 && app(&h).drawn_map.fetching_for_test() > 2
    });
    h.state_mut().as_mut().unwrap().screen = Screen::Settings;
    h.run_steps(2);
    GATE.open();
    crate::test_support::wait_until("the two held requests taken in off screen", || {
        h.run_steps(1);
        !app(&h).drawn_map.busy()
    });
    assert_eq!(fetch.regions().len(), 2, "nothing queued was asked for: {:?}", fetch.regions());
}

/// At the closest zoom on a phone (2.625 pixels a point, 48 pt a tile: 126 px a tile) the
/// map is drawn at 128 px a tile.
#[test]
fn closest_zoom_asks_the_128_bucket_on_a_phone() {
    let tag = "hl-map-bucket";
    let mut h = with_app(egui_kittest::Harness::builder().with_size(PHONE).with_pixels_per_point(2.625), tag);
    wait_sync_idle(&mut h);
    set_read(&mut h, sample());
    h.state_mut().as_mut().unwrap().screen = Screen::Highlights;
    h.run_steps(3);
    use_pictures(&mut h, tag);
    to_markers(&mut h);
    press_label(&mut h, "3203, 3205");
    h.run_steps(2);
    while view(&h).ppt < MAX_PPT {
        press_button(&mut h, "Zoom in");
        h.run_steps(1);
    }
    let buckets = |h: &AppHarness| {
        let mut ids = Vec::new();
        fn walk(s: &egui::Shape, ids: &mut Vec<egui::TextureId>) {
            match s {
                egui::Shape::Mesh(m) if m.texture_id != egui::TextureId::default() => ids.push(m.texture_id),
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, ids)),
                _ => {}
            }
        }
        for cs in &h.output().shapes {
            walk(&cs.shape, &mut ids);
        }
        let tex = h.ctx.tex_manager();
        let tex = tex.read();
        // Named map-<floor>-<rx>-<ry>-<bucket>-<cx>-<cy>.
        ids.iter().filter_map(|id| tex.meta(*id)).filter_map(|m| m.name.strip_prefix("map-").map(|n| n.split('-').nth(3).unwrap_or("").to_string())).collect::<Vec<_>>()
    };
    crate::test_support::wait_until("the map drawn at the 128 bucket alone", || {
        h.run_steps(1);
        let b = buckets(&h);
        !b.is_empty() && b.iter().all(|b| b == "128") && !shows(&h, LOADING_STRIP)
    });
}

#[test]
fn floor_switch_counts() {
    // Around 3232, 3232: two on the ground, one on floor 1; another place has one on floor 2.
    let read = read_of(&files(&[], &[("50_50_thl.json", &["0,3,5", "0,4,5", "1,10,0"]), ("45_51_thl.json", &["2,54,18"])]));
    // At 360 pt and at 327 (360 dp at 110 %), with the phone's touch size: the four
    // floors fit, their names and counts inside their cells.
    let _phone = crate::ui::widgets::phone_touch_for_test();
    for w in [327.0, 360.0] {
        let mut h = on_pictures(&format!("hl-map-floors-fit-{w}"), vec2(w, 800.0), read.clone());
        press_label(&mut h, "3203, 3205");
        h.run_steps(2);
        let out = super::layout_tests::overflows(&h, "map page");
        assert!(out.is_empty(), "{w}: {}", out.join("\n"));
        for (label, shown) in [("Floor 2, none here", "Floor 2"), ("Floor 3, none here", "none here")] {
            let cell = h.get_by_role_and_label(Role::RadioButton, label).rect();
            assert!(cell.right() <= w + 0.5, "{w}: {label} on screen: {cell:?}");
            assert!(painted(&h, shown).iter().any(|p| cell.contains_rect(p.0)), "{w}: {shown:?} inside {label}'s cell");
        }
    }
    drop(_phone);
    let mut h = on_pictures("hl-map-floors", PHONE, read);
    press_label(&mut h, "3203, 3205");
    h.run_steps(2);
    for (label, on) in [("Ground, 2 here", true), ("Floor 1, 1 here", false), ("Floor 2, none here", false), ("Floor 3, none here", false)] {
        let n = h.get_by_role_and_label(Role::RadioButton, label);
        assert_eq!(n.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True), on, "{label}");
    }
    let centre = view(&h).centre;
    press_label(&mut h, "Floor 1, 1 here");
    h.run_steps(2);
    let v = view(&h);
    assert_eq!((v.plane, v.centre), (1, centre), "the floor changes, the centre stays");
    assert!(h.get_by_role_and_label(Role::RadioButton, "Floor 1, 1 here").accesskit_node().toggled() == Some(egui::accesskit::Toggled::True));
}

/// Only the regions in view are fetched, each once, and the neighbours they are drawn
/// with (a region's data holds every floor: another floor fetches nothing more).
#[test]
fn only_visible_regions_fetched() {
    let fetch = Watched::new(pictures(), None);
    let mut h = on_map_with("hl-map-asked", PHONE, sample(), fetch.clone(), newest(Some(PICTURES)));
    assert!(fetch.regions().is_empty(), "nothing before a map shows");
    press_label(&mut h, "3203, 3205");
    // The neighbours are asked for once a chunk is drawn without them: all of them in.
    settle_map(&mut h);
    let in_view: std::collections::BTreeSet<(u8, u8)> = regions_in_view(&view(&h), map_rect(&h), centre_bounds(&[])).into_iter().collect();
    let asked = fetch.regions();
    let once: std::collections::BTreeSet<(u8, u8)> = asked.iter().copied().collect();
    assert_eq!(once.len(), asked.len(), "each region once: {asked:?}");
    assert!(in_view.is_subset(&once), "the regions in view: {in_view:?} of {once:?}");
    let near = |&(x, y): &(u8, u8)| in_view.iter().any(|&(vx, vy)| x.abs_diff(vx) <= 1 && y.abs_diff(vy) <= 1);
    assert!(once.iter().all(near), "else only their neighbours: {once:?}");
    assert!(in_view.len() <= 20);
    press_label(&mut h, "Floor 1, 1 here");
    settle_map(&mut h);
    assert_eq!(fetch.regions(), asked, "floor 1 fetches nothing more");
}

/// Zoomed fully out on a phone (a tile a point): every region in view with map data is
/// fetched once, and none is decoded twice while the map shows them, nor after a pan two
/// regions east and back and a switch to floor 1 there (the decoded regions kept hold the
/// regions in view and their neighbours at both places: with only 64 kept, those panned
/// away from were let go and decoded again to draw floor 1).
#[test]
fn far_zoom_fetches_each_region_once() {
    let fetch = Watched::new(pictures(), None);
    let mut h = on_map_with("hl-map-far-out", PHONE, sample(), fetch.clone(), newest(Some(PICTURES)));
    press_label(&mut h, "3203, 3205");
    h.run_steps(2);
    while view(&h).ppt > LEAST_PPT {
        press_button(&mut h, "Zoom out");
        h.run_steps(1);
    }
    assert_eq!(view(&h).ppt, LEAST_PPT, "a phone goes out to a tile a point");
    settle_map(&mut h);
    // A while longer at the same place: nothing let go and asked for again.
    for _ in 0..20 {
        h.run_steps(1);
    }
    settle_map(&mut h);
    let start = view(&h).centre;
    let r = map_rect(&h);
    let kept_before = app(&h).drawn_map.decoded_for_test().len();
    assert!(kept_before > 64, "more decoded than the old cap kept: {kept_before}");
    // Two regions east (the map's content dragged west) and back, the map settling at each.
    let pan = vec2(2.0 * 64.0 * LEAST_PPT, 0.0);
    super::bank_tests::drag(&mut h, r.center() + pan / 2.0, r.center() - pan / 2.0);
    assert!(view(&h).centre.x > start.x + 100.0, "panned east: {:?}", view(&h).centre);
    settle_map(&mut h);
    super::bank_tests::drag(&mut h, r.center() - pan / 2.0, r.center() + pan / 2.0);
    assert!((view(&h).centre - start).length() < 16.0, "back: {:?} from {start:?}", view(&h).centre);
    settle_map(&mut h);
    // Back there the chunks drawn before are still shown; floor 1 draws every region in
    // view again, from the decoded regions kept.
    press_label(&mut h, "Floor 1, 1 here");
    settle_map(&mut h);
    for _ in 0..20 {
        h.run_steps(1);
    }
    settle_map(&mut h);
    let in_view: Vec<(u8, u8)> = regions_in_view(&view(&h), map_rect(&h), centre_bounds(&[]));
    let present: Vec<(u8, u8)> = in_view.iter().copied().filter(|(x, y)| PICTURE_RX.contains(x) && PICTURE_RY.contains(y)).collect();
    assert!(present.len() > 40, "far more than the 20 regions of before: {}", present.len());
    let asked = fetch.regions();
    for r in &present {
        assert_eq!(asked.iter().filter(|&a| a == r).count(), 1, "{r:?} fetched once: {asked:?}");
    }
    let once: std::collections::BTreeSet<(u8, u8)> = asked.iter().copied().collect();
    assert_eq!(once.len(), asked.len(), "no region fetched twice: {asked:?}");
    let decoded = app(&h).drawn_map.decoded_for_test();
    for r in &present {
        assert_eq!(decoded.get(r), Some(&1), "{r:?} decoded once");
    }
    assert!(decoded.values().all(|&n| n == 1), "no region decoded twice: {decoded:?}");
    assert!(lines_and_pictures(&h, theme::BORDER, map_rect(&h)).1 >= present.len(), "every region in view drawn");
}

/// Zoomed fully out, a marker is still a dot to see: the one on the floor shown filled
/// and at least 4 pt a side (as at 4 pt a tile), the one on another floor dashed about as
/// large.
#[test]
fn markers_stay_visible_zoomed_fully_out() {
    let mut h = on_map("hl-map-far-marks", PHONE, sample(), no_network());
    press_label(&mut h, "3203, 3205");
    h.run_steps(2);
    while view(&h).ppt > LEAST_PPT {
        press_button(&mut h, "Zoom out");
        h.run_steps(1);
    }
    h.run_steps(2);
    let filled = marker_rects(&h);
    assert!(!filled.is_empty(), "the marker on the ground floor is drawn");
    assert!(filled.iter().all(|m| m.width() >= 4.0 - 1e-3 && m.height() >= 4.0 - 1e-3), "{filled:?}");
    // The floor-1 marker at 3210, 3200: its dashes span about 4 pt.
    let at = to_screen(&view(&h), map_rect(&h), egui::pos2(3210.5, 3200.5));
    let mut dashes = egui::Rect::NOTHING;
    fn walk(s: &egui::Shape, at: egui::Pos2, out: &mut egui::Rect) {
        match s {
            egui::Shape::LineSegment { points, stroke } if stroke.color == egui::Color32::from_rgb(0, 255, 255) => {
                for p in points.iter().filter(|p| (**p - at).length() < 6.0) {
                    *out = out.union(egui::Rect::from_min_max(*p, *p));
                }
            }
            egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, at, out)),
            _ => {}
        }
    }
    for cs in &h.output().shapes {
        walk(&cs.shape, at, &mut dashes);
    }
    assert!(dashes.width() >= 3.0 && dashes.height() >= 3.0, "the other floor's marker is dashed about 4 pt a side: {dashes:?}");
}

/// The map asks for the list of caches only with no weekly check recorded (a fresh
/// install), once, then not for 5 minutes; with a check recorded, however old, never (the
/// menus' check does, and tells it of a newer cache), and it draws the recorded cache.
#[test]
fn map_asks_for_the_cache_list_only_without_a_record() {
    static ASKED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    fn counted(_: &osrs_menus::Validators) -> Result<osrs_menus::CachesJson, osrs_menus::MenuError> {
        ASKED.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Err(osrs_menus::MenuError::Http("archive.openrs2.org: no network".into()))
    }
    let asked = || ASKED.load(std::sync::atomic::Ordering::SeqCst);
    let tag = "hl-map-list";
    let mut h = on_highlights(tag, PHONE, sample());
    let cache = app(&h).cache_dir.clone();
    let menus = crate::menus::menus_dir(&cache);
    let _ = std::fs::remove_dir_all(&menus);
    let use_map = |h: &mut AppHarness, tag: &str, fetch: Arc<dyn osrs_map::Fetch>| {
        let a = h.state_mut().as_mut().unwrap();
        a.menus.source = crate::menus::Source { caches_json: counted, build: |_| unreachable!() };
        let _ = std::fs::remove_dir_all(tiles_dir(tag));
        a.drawn_map = DrawnMap::new(&tiles_dir(tag), fetch, crate::app::map_newest(&cache, a.menus.source.caches_json));
    };
    // Opened again at once (as when the menus learn of a newer cache), three times.
    let reopen = |h: &mut AppHarness| {
        for _ in 0..3 {
            h.state_mut().as_mut().unwrap().drawn_map.newest_known(0);
            h.run_steps(1);
            settle_map(h);
            // Asked again, the regions load a while: the strip may go, and comes back.
            step_until_painted(h, OFFLINE_STRIP, true);
        }
    };
    use_map(&mut h, tag, no_network());
    to_markers(&mut h);
    press_label(&mut h, "3203, 3205");
    step_until_painted(&mut h, OFFLINE_STRIP, true);
    reopen(&mut h);
    assert_eq!(asked(), 1, "no check recorded: asked once, not again within 5 minutes");

    // A check recorded long ago (1970) names cache 7: never asked.
    std::fs::create_dir_all(&menus).unwrap();
    std::fs::write(menus.join("menus-checked.txt"), format!("0 {PICTURES}\n")).unwrap();
    assert_eq!(crate::menus::newest_recorded(&menus), Some(PICTURES));
    use_map(&mut h, "hl-map-list-offline", no_network());
    h.run_steps(1);
    step_until_painted(&mut h, OFFLINE_STRIP, true);
    reopen(&mut h);
    assert_eq!(asked(), 1, "a check recorded: the list never asked for");
    use_map(&mut h, "hl-map-list-drawn", pictures());
    h.run_steps(1);
    settle_map(&mut h);
    assert!(lines_and_pictures(&h, theme::BORDER, map_rect(&h)).1 > 0, "drawn from the recorded cache");
    for strip in [OLDER_STRIP, OFFLINE_STRIP, NO_PICTURE_STRIP] {
        assert!(!shows(&h, strip), "{strip:?}");
    }
    assert_eq!(asked(), 1);
}

/// The folder read again while the map page shows: the page closes (its marker may be
/// gone), back to the list.
#[test]
fn new_read_closes_map_page() {
    let mut h = on_map("hl-map-reread", PHONE, sample(), no_network());
    press_label(&mut h, "3210, 3200");
    h.run_steps(2);
    assert!(map_shown(&h));
    // Its marker removed in the game.
    set_read(&mut h, read_of(&files(&[], &[("45_51_thl.json", &["0,54,18"])])));
    h.run_steps(2);
    assert!(!map_shown(&h), "the page closed");
    assert_eq!(app(&h).highlights.selected_for_test(), None);
    assert!(h.query_by_label("2934, 3282").is_some(), "the list shows the new read");
    // Nothing left at all: still the list, its empty state.
    press_label(&mut h, "2934, 3282");
    h.run_steps(2);
    set_read(&mut h, read_of(&[]));
    h.run_steps(2);
    assert!(!map_shown(&h) && shows(&h, NO_MARKERS));
}

/// A marker outside the map squares' box (x 7000, y 7000) opens with the map centred on
/// it; panning far past it stays half a region past the marker.
#[test]
fn far_marker_centres_and_pan_stays_clamped() {
    let read = read_of(&files(&[], &[("50_50_thl.json", &["0,3,5"]), ("109_109_thl.json", &["0,24,24"])]));
    let mut h = on_map("hl-map-far", PHONE, read, no_network());
    press_label(&mut h, "7000, 7000");
    h.run_steps(2);
    assert_eq!(view(&h).centre, egui::pos2(7000.5, 7000.5), "centred exactly on it");
    let r = map_rect(&h);
    assert!(marker_rects(&h).iter().any(|m| m.contains(r.center())), "drawn in the middle");
    for _ in 0..6 {
        press_button(&mut h, "Zoom out");
    }
    for _ in 0..4 {
        super::bank_tests::drag(&mut h, r.center() + vec2(150.0, 0.0), r.center() - vec2(150.0, 0.0));
    }
    assert_eq!(view(&h).centre.x, 7001.0 + 32.0, "east: stops half a region past the marker");
}

// ---- Editing -------------------------------------------------------------------

const TESTMAN: &str = "2|Testman|Talk-to|Bank|Collect|||||||";

fn npc(name: &str, options: [&str; 5]) -> osrs_menus::NpcTag {
    osrs_menus::NpcTag { name: name.into(), options: options.map(String::from) }
}

/// Made-up NPCs for Tag all: Testman twice (with options, and with none), Testman tutor,
/// and a name with the game's colour markup.
fn menus_with_tags() -> Arc<osrs_menus::MenuIndex> {
    let tags = vec![
        npc("Testman", ["Talk-to", "Bank", "Collect", "", ""]),
        npc("Testman", ["", "", "", "", ""]),
        npc("Testman tutor", ["Talk-to", "", "", "", ""]),
        npc("<col=ff9040>Testguard</col>", ["Attack", "", "", "", ""]),
    ];
    Arc::new(super::sample_menus(2778).with_npc_tags(Some(tags)))
}

fn use_menus(h: &mut AppHarness, menus: Option<Arc<osrs_menus::MenuIndex>>) {
    h.state_mut().as_mut().unwrap().menus.index = menus;
    h.run_steps(2);
}

fn session(h: &AppHarness) -> &crate::session::Session {
    &app(h).ws.as_ref().unwrap().session
}

fn changes(h: &AppHarness) -> usize {
    session(h).changes()
}

/// The Highlights shown now.
fn shown_now(h: &AppHarness) -> Highlights {
    match &*session(h).highlights() {
        HighlightsRead::Read(r) => r.clone(),
        HighlightsRead::Unreadable(why) => panic!("unreadable: {why}"),
    }
}

fn marker_at(h: &AppHarness, x: i32, y: i32, plane: u8) -> bool {
    shown_now(h).markers.iter().any(|m| (m.x, m.y, m.plane) == (x, y, plane))
}

fn mode(h: &AppHarness) -> MapMode {
    app(h).highlights.mode_for_test()
}

fn disabled(h: &AppHarness, label: &str) -> bool {
    h.get_all_by_role_and_label(Role::Button, label).last().unwrap_or_else(|| panic!("no {label:?} button")).accesskit_node().is_disabled()
}

/// The last text field drawn (a dialog's, or the map pane's beside the list).
fn last_field(h: &AppHarness) -> egui::Pos2 {
    h.get_all_by_role(Role::TextInput).last().unwrap().rect().center()
}

/// Opens Tag all and types `query` in its box.
fn tag_all(h: &mut AppHarness, query: &str) {
    press_button(h, TAG_ALL);
    h.run_steps(3);
    assert!(h.query_by_label(TAG_TITLE).is_some(), "the dialog opened");
    let field = last_field(h);
    retype(h, field, query);
}

/// Taps the map `dx`, `dy` points from its middle.
fn tap_map(h: &mut AppHarness, dx: f32, dy: f32) {
    let at = map_rect(h).center() + vec2(dx, dy);
    super::bank_tests::tap(h, at, egui::PointerButton::Primary);
    // A pick can take a refusal's line out of the bar (which then gets shorter): settled.
    h.run_steps(3);
}

/// The tile `dx`, `dy` points from the map's middle.
fn tile_off_middle(h: &AppHarness, dx: f32, dy: f32) -> Tile {
    let r = map_rect(h);
    tile_at(&view(h), r, r.center() + vec2(dx, dy))
}

/// The radio of floor `name` ("Floor 1, 2 here").
fn floor_radio(h: &mut AppHarness, name: &str) {
    let prefix = format!("{name}, ");
    let at = h.get_all_by(|n| n.role() == Role::RadioButton && n.label().is_some_and(|l| l.starts_with(&prefix))).last().unwrap().rect().center();
    super::bank_tests::tap(h, at, egui::PointerButton::Primary);
    h.run_steps(2);
}

#[test]
fn tag_all_picker_ticks_and_counts() {
    let mut h = on_highlights("hl-tag-all", DESKTOP, read_of(&files(&[TESTMAN], &[])));
    use_menus(&mut h, Some(menus_with_tags()));
    press_button(&mut h, TAG_ALL);
    h.run_steps(3);
    assert!(h.query_by_label(TAG_TITLE).is_some(), "Tag all NPCs opened");
    assert!(shows(&h, &crate::ui::highlights::tag_hint()), "with its hint while the box is empty");
    let field = last_field(&h);
    retype(&mut h, field, "testman");
    let (tagged, bare) = ("Testman. Talk-to \u{b7} Bank \u{b7} Collect", "Testman. no menu options");
    assert!(toggled(&h, tagged), "the tag there already is ticked");
    assert!(!toggled(&h, bare), "the same name with other options is another tag");
    assert!(h.query_by_label("Testman tutor. Talk-to").is_some());
    press_label(&mut h, bare);
    h.run_steps(2);
    assert!(toggled(&h, bare), "ticked once tagged");
    assert!(h.query_by_label(TAG_TITLE).is_some(), "the dialog stays open");
    assert_eq!(changes(&h), 1, "one change");
    // Shown and found without the game's markup, stored with it.
    retype(&mut h, field, "guard");
    assert!(h.query_by_label("Testguard. Attack").is_some(), "shown without markup");
    retype(&mut h, field, "col");
    assert!(h.query_by_label("Testguard. Attack").is_none(), "the markup isn't searched");
    retype(&mut h, field, "testg");
    press_label(&mut h, "Testguard. Attack");
    h.run_steps(2);
    press_button(&mut h, "Done");
    h.run_steps(2);
    assert!(h.query_by_label(TAG_TITLE).is_none(), "Done closes it");
    assert_eq!(tab_label(&h, "NPC highlights"), "NPC highlights \u{b7} 3");
    assert_eq!(changes(&h), 2);
    let names: Vec<String> = shown_now(&h).tags.iter().map(|t| t.name.clone()).collect();
    assert!(names.contains(&"<col=ff9040>Testguard</col>".to_string()), "the game's form kept: {names:?}");
    assert!(shows(&h, "Testguard") && !shows(&h, "<col=ff9040>Testguard</col>"), "the list shows it without markup");
    assert!(h.query_by_role_and_label(Role::Button, "Undo Tagged \"Testguard\"").is_some(), "its Undo toast");
}

#[test]
fn ticked_row_tap_does_nothing() {
    let mut h = on_highlights("hl-tag-ticked", DESKTOP, read_of(&files(&[TESTMAN], &[])));
    use_menus(&mut h, Some(menus_with_tags()));
    tag_all(&mut h, "testman");
    let tagged = "Testman. Talk-to \u{b7} Bank \u{b7} Collect";
    press_label(&mut h, tagged);
    h.run_steps(2);
    assert_eq!(changes(&h), 0, "nothing changed");
    assert!(toggled(&h, tagged), "still ticked");
    assert!(h.query_by_label_contains("Undo Tagged").is_none(), "no toast");
    assert_eq!(shown_now(&h).tags.len(), 1);
}

#[test]
fn no_menus_says_build() {
    let mut h = on_highlights("hl-tag-no-menus", DESKTOP, sample());
    use_menus(&mut h, None);
    assert!(shows(&h, TAGS_BUILD_MENUS), "says to build the menus");
    assert!(disabled(&h, TAG_ALL), "no NPC names to offer: no Tag all");
    press_button(&mut h, TAG_ALL);
    h.run_steps(2);
    assert!(h.query_by_label(TAG_TITLE).is_none(), "never an empty list");
    use_menus(&mut h, Some(menus_with_tags()));
    assert!(!shows(&h, TAGS_BUILD_MENUS) && !disabled(&h, TAG_ALL), "built: Tag all offers them");
}

#[test]
fn older_index_says_refresh() {
    let mut h = on_highlights("hl-tag-old-menus", DESKTOP, sample());
    use_menus(&mut h, Some(Arc::new(super::sample_menus(2778))));
    assert!(shows(&h, TAGS_REFRESH_MENUS), "says to refresh the menus");
    assert!(!shows(&h, TAGS_BUILD_MENUS));
    assert!(disabled(&h, TAG_ALL));
}

#[test]
fn x_and_hold_remove_with_undo_toast() {
    let mut h = on_highlights("hl-remove", PHONE, sample());
    let cross = h.get_by_role_and_label(Role::Button, "Untag Goblin (level-2)").rect().center();
    super::bank_tests::tap(&mut h, cross, egui::PointerButton::Primary);
    h.run_steps(2);
    assert_eq!(tab_label(&h, "NPC highlights"), "NPC highlights \u{b7} 2");
    assert_eq!(changes(&h), 1);
    let undo = h.get_by_role_and_label(Role::Button, "Undo Untagged \"Goblin (level-2)\"").rect().center();
    super::bank_tests::tap(&mut h, undo, egui::PointerButton::Primary);
    h.run_steps(2);
    assert_eq!(tab_label(&h, "NPC highlights"), "NPC highlights \u{b7} 3", "Undo puts it back");
    assert_eq!(changes(&h), 0);
    // A tile marker through its hold menu.
    to_markers(&mut h);
    let row = super::bank_tests::centre_of(&h, "3210, 3200");
    super::bank_tests::tap(&mut h, row, egui::PointerButton::Secondary);
    h.run_steps(2);
    assert!(h.query_by_label("Choose Option").is_some());
    // The menu's entry (the row's own ✕ is the narrow one).
    h.get_all_by_label("Remove 3210, 3200").find(|n| n.rect().width() > 60.0).unwrap().click();
    h.run_steps(2);
    assert!(!marker_at(&h, 3210, 3200, 1), "removed");
    assert_eq!(tab_label(&h, "Tile markers"), "Tile markers \u{b7} 2");
    assert!(h.query_by_role_and_label(Role::Button, "Undo Removed tile 3210, 3200").is_some(), "its Undo toast");
    assert!(app(&h).highlights.selected_for_test().is_none(), "the hold selected nothing");
}

/// The marker selected goes with Delete (desktop).
#[test]
fn delete_removes_selected_marker() {
    let mut h = on_highlights("hl-delete", DESKTOP, sample());
    to_markers(&mut h);
    press_label(&mut h, "3210, 3200");
    h.run_steps(2);
    h.key_press(egui::Key::Delete);
    h.run_steps(2);
    assert!(!marker_at(&h, 3210, 3200, 1), "Delete removed it");
    assert_eq!(app(&h).highlights.selected_for_test(), None, "and let it go");
    assert!(h.query_by_role_and_label(Role::Button, "Undo Removed tile 3210, 3200").is_some());
    h.key_press(egui::Key::Delete);
    h.run_steps(2);
    assert_eq!(shown_now(&h).markers.len(), 2, "nothing selected: Delete does nothing");
}

#[test]
fn mark_picks_then_commits_stays_open() {
    let mut h = on_map("hl-mark", PHONE, sample(), no_network());
    press_button(&mut h, MARK_A_TILE);
    h.run_steps(2);
    assert_eq!(mode(&h), MapMode::Mark);
    assert!(map_shown(&h) && shows(&h, MARK_TITLE), "the marking page");
    assert!(shows(&h, &pick_hint()) && disabled(&h, MARK_NONE), "nothing picked: nothing to mark");
    let t = tile_off_middle(&h, 0.0, 0.0);
    tap_map(&mut h, 0.0, 0.0);
    assert_eq!(changes(&h), 0, "a tap only picks");
    let mark = mark_label(t);
    assert!(!disabled(&h, &mark));
    press_button(&mut h, &mark);
    h.run_steps(2);
    assert!(marker_at(&h, t.x, t.y, 0), "marked on the floor shown");
    assert_eq!(changes(&h), 1);
    assert!(shows(&h, MARK_TITLE) && map_shown(&h), "the page stays open");
    assert!(disabled(&h, MARK_NONE), "the pick is used up");
    assert!(h.query_by_role_and_label(Role::Button, &format!("Undo Marked tile {}, {}", t.x, t.y)).is_some());
    // Another, in a row.
    let t2 = tile_off_middle(&h, 2.0 * OPEN_PPT, 0.0);
    tap_map(&mut h, 2.0 * OPEN_PPT, 0.0);
    press_button(&mut h, &mark_label(t2));
    h.run_steps(2);
    assert!(marker_at(&h, t2.x, t2.y, 0));
    assert_eq!((changes(&h), shown_now(&h).markers.len()), (2, 5));
    press_button(&mut h, "Done");
    h.run_steps(2);
    assert!(!map_shown(&h) && mode(&h) == MapMode::View, "Done goes back to the list");
    assert!(h.query_by_label(&format!("{}, {}", t2.x, t2.y)).is_some(), "the new markers listed");
}

#[test]
fn marked_tile_disables_commit() {
    let mut h = on_map("hl-mark-marked", DESKTOP, sample(), no_network());
    press_button(&mut h, MARK_A_TILE);
    h.run_steps(2);
    // 3203, 3205 is marked on the ground: its tile on the map.
    let r = map_rect(&h);
    let at = to_screen(&view(&h), r, egui::pos2(3203.5, 3205.5));
    assert!(r.contains(at), "in view: {at:?} in {r:?}");
    super::bank_tests::tap(&mut h, at, egui::PointerButton::Primary);
    h.run_steps(2);
    let t = Tile { x: 3203, y: 3205 };
    assert!(disabled(&h, &mark_label(t)), "marked here already: can't be marked again");
    assert!(shows(&h, &marked_already(t)));
    floor_radio(&mut h, "Floor 1");
    assert!(disabled(&h, MARK_NONE), "the pick was of the Ground");
    let at = to_screen(&view(&h), map_rect(&h), egui::pos2(3203.5, 3205.5));
    super::bank_tests::tap(&mut h, at, egui::PointerButton::Primary);
    h.run_steps(4);
    assert!(!disabled(&h, &mark_label(t)), "not on Floor 1: it can be marked there");
    press_button(&mut h, &mark_label(t));
    h.run_steps(2);
    assert!(marker_at(&h, 3203, 3205, 1) && marker_at(&h, 3203, 3205, 0), "a marker per floor");
}

#[test]
fn map_tap_never_removes() {
    let mut h = on_map("hl-map-tap", PHONE, sample(), no_network());
    press_label(&mut h, "3210, 3200");
    h.run_steps(2);
    // The marker is in the map's middle: tapping it on its own page does nothing.
    tap_map(&mut h, 0.0, 0.0);
    tap_map(&mut h, 0.0, 0.0);
    assert!(marker_at(&h, 3210, 3200, 1) && changes(&h) == 0, "a tap never unmarks");
    press_button(&mut h, BACK_TO_LIST);
    h.run_steps(2);
    // Marking: a tap on a marked tile only picks it.
    press_button(&mut h, MARK_A_TILE);
    h.run_steps(2);
    floor_radio(&mut h, "Floor 1");
    let r = map_rect(&h);
    let at = to_screen(&view(&h), r, egui::pos2(3210.5, 3200.5));
    if r.contains(at) {
        super::bank_tests::tap(&mut h, at, egui::PointerButton::Primary);
        h.run_steps(2);
    }
    assert_eq!((shown_now(&h).markers.len(), changes(&h)), (3, 0), "nothing removed or marked");
}

#[test]
fn move_one_change_back_cancels_first() {
    let mut h = on_map("hl-move", PHONE, sample(), no_network());
    press_label(&mut h, "3210, 3200");
    h.run_steps(2);
    press_button(&mut h, MOVE);
    h.run_steps(2);
    assert_eq!(mode(&h), MapMode::Move { key: "50_50_thl.json|1,10,0".into() });
    assert!(shows(&h, "moving 3210, 3200") && shows(&h, &move_hint()));
    assert!(disabled(&h, crate::ui::highlights::MOVE_NONE));
    // Back cancels the move first, the page stays; then it closes.
    press_button(&mut h, BACK_TO_LIST);
    h.run_steps(2);
    assert_eq!(mode(&h), MapMode::View);
    assert!(map_shown(&h) && shows(&h, "3210, 3200 \u{b7} Floor 1"), "back on the marker's page");
    press_button(&mut h, MOVE);
    h.run_steps(2);
    let t = tile_off_middle(&h, OPEN_PPT, 0.0);
    assert_eq!(t, Tile { x: 3211, y: 3200 });
    tap_map(&mut h, OPEN_PPT, 0.0);
    assert!(!disabled(&h, CANCEL));
    press_button(&mut h, &move_label(t));
    h.run_steps(2);
    assert!(marker_at(&h, 3211, 3200, 1) && !marker_at(&h, 3210, 3200, 1), "moved, on its floor");
    assert_eq!(changes(&h), 1, "one change");
    assert_eq!(mode(&h), MapMode::View);
    assert_eq!(app(&h).highlights.selected_for_test().as_deref(), Some("50_50_thl.json|1,11,0"), "the moved marker stays selected");
    assert!(shows(&h, "3211, 3200 \u{b7} Floor 1"));
    assert!(h.query_by_role_and_label(Role::Button, "Undo Moved tile 3210, 3200 to 3211, 3200").is_some());
    // One undo step.
    ctrl(&mut h, egui::Key::Z);
    assert!(marker_at(&h, 3210, 3200, 1) && !marker_at(&h, 3211, 3200, 1));
    assert_eq!(changes(&h), 0);
    // Moving onto its own tile, or onto a marked one, is no move.
    press_label(&mut h, "3210, 3200");
    h.run_steps(2);
    press_button(&mut h, MOVE);
    h.run_steps(2);
    tap_map(&mut h, 0.0, 0.0);
    assert!(disabled(&h, &move_label(Tile { x: 3210, y: 3200 })), "its own tile");
}

#[test]
fn escape_cancels_move() {
    let mut h = on_map("hl-move-escape", DESKTOP, sample(), no_network());
    press_label(&mut h, "3210, 3200");
    h.run_steps(2);
    press_button(&mut h, MOVE);
    h.run_steps(2);
    tap_map(&mut h, OPEN_PPT, 0.0);
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    assert_eq!(mode(&h), MapMode::View, "Escape cancels the move");
    assert_eq!(changes(&h), 0);
    assert!(toggled(&h, "3210, 3200"), "the marker still selected");
    // Marking: Escape lets the pick go, then closes the marking map.
    press_button(&mut h, MARK_A_TILE);
    h.run_steps(2);
    tap_map(&mut h, 0.0, 0.0);
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    assert_eq!(mode(&h), MapMode::Mark, "the pick went first");
    assert!(disabled(&h, MARK_NONE));
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    assert_eq!(mode(&h), MapMode::View, "then the marking map");
    assert_eq!(app(&h).screen, Screen::Highlights);
}

#[test]
fn mark_opens_last_looked_else_lumbridge() {
    let mut h = on_map("hl-mark-opens", DESKTOP, sample(), no_network());
    press_button(&mut h, MARK_A_TILE);
    h.run_steps(2);
    let v = view(&h);
    assert_eq!((v.centre, v.plane), (egui::pos2(3222.5, 3218.5), 0), "nowhere looked, nothing marked: Lumbridge");
    let t = tile_off_middle(&h, 4.0 * OPEN_PPT, 0.0);
    tap_map(&mut h, 4.0 * OPEN_PPT, 0.0);
    press_button(&mut h, &mark_label(t));
    h.run_steps(2);
    press_button(&mut h, "Done");
    h.run_steps(2);
    assert_eq!(crate::settings::map_at(app(&h).ctl.settings()), Some((3222, 3218, 0)), "where it looked, kept for this device");
    // Without that setting: the tile last marked this run.
    let key = format!("{}map_at", crate::settings::DEVICE);
    h.state_mut().as_mut().unwrap().ctl.save_settings(vec![(key, Vec::new())]);
    press_button(&mut h, MARK_A_TILE);
    h.run_steps(2);
    assert_eq!(view(&h).centre, egui::pos2(t.x as f32 + 0.5, t.y as f32 + 0.5), "the last marked");
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    // Where it last looked wins.
    h.state_mut().as_mut().unwrap().ctl.save_settings(crate::settings::map_at_edit(3092, 3243, 1));
    press_button(&mut h, MARK_A_TILE);
    h.run_steps(2);
    let v = view(&h);
    assert_eq!((v.centre, v.plane), (egui::pos2(3092.5, 3243.5), 1));
}

#[test]
fn place_search_moves_map() {
    let mut h = on_map("hl-place-search", DESKTOP, sample(), no_network());
    use_menus(&mut h, Some(menus_with_labels()));
    press_button(&mut h, MARK_A_TILE);
    h.run_steps(2);
    let field = last_field(&h);
    retype(&mut h, field, "testf");
    press_button(&mut h, "Testford");
    h.run_steps(2);
    let v = view(&h);
    assert_eq!((v.centre, v.plane), (egui::pos2(2930.5, 3280.5), 0), "centred on the place, on its floor");
    assert!(h.query_by_role_and_label(Role::Button, "Testford").is_none(), "the results close");
}

#[test]
fn kept_rows_have_no_x() {
    let mut fs = files(&[BANKER], &[("50_50_thl.json", &["0,3,5"])]);
    fs.push(("notes.txt".into(), b"mine".to_vec()));
    let mut h = on_highlights("hl-kept-x", PHONE, read_of(&fs));
    assert!(h.query_by_label("notes.txt, not a file the app reads").is_some(), "the kept file listed");
    assert!(h.query_by_label_contains("Remove notes").is_none(), "with no remove");
    assert!(h.query_by_role_and_label(Role::Button, "Untag Banker").is_some(), "a tag has one");
    to_markers(&mut h);
    assert!(h.query_by_label_contains("Remove notes").is_none());
    assert!(h.query_by_role_and_label(Role::Button, "Remove 3203, 3205").is_some());
}

/// A region file that can't be read refuses a mark in it, saying why (the session's
/// words); the tags' file that can't be read leaves no Tag all.
#[test]
fn refused_mark_says_why() {
    let mut fs = files(&[], &[("45_51_thl.json", &["0,54,18"])]);
    fs.push(("50_50_thl.json".into(), b"{".to_vec()));
    fs.push(("groups_hl.json".into(), b"{".to_vec()));
    let mut h = on_map("hl-refused", DESKTOP, read_of(&fs), no_network());
    use_menus(&mut h, Some(menus_with_tags()));
    press_button(&mut h, MARK_A_TILE);
    h.run_steps(2);
    // Lumbridge is in region (50, 50).
    let t = tile_off_middle(&h, 0.0, 0.0);
    tap_map(&mut h, 0.0, 0.0);
    press_button(&mut h, &mark_label(t));
    h.run_steps(2);
    assert_eq!(changes(&h), 0, "nothing marked");
    assert!(h.query_by_label_contains("50_50_thl.json can't be edited").is_some(), "says why");
    h.key_press(egui::Key::Escape);
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    let tags = tab_label(&h, "NPC highlights");
    press_label(&mut h, &tags);
    h.run_steps(2);
    assert!(disabled(&h, TAG_ALL), "the tags' file can't be read: no Tag all");
}

#[test]
fn bottom_bar_per_tab_phone_desktop() {
    let mut h = on_highlights("hl-bar-phone", PHONE, sample());
    use_menus(&mut h, Some(menus_with_tags()));
    let nav = h.get_by_role_and_label(Role::Button, "Highlights").rect();
    let tag = h.get_by_role_and_label(Role::Button, TAG_ALL).rect();
    assert!(tag.bottom() <= nav.top() + 0.5 && tag.top() > PHONE.y / 2.0, "at the bottom, over the navigation: {tag:?}");
    assert!(h.query_by_role_and_label(Role::Button, MARK_A_TILE).is_none());
    to_markers(&mut h);
    assert!(h.query_by_role_and_label(Role::Button, MARK_A_TILE).is_some() && h.query_by_role_and_label(Role::Button, TAG_ALL).is_none());
    press_button(&mut h, MARK_A_TILE);
    h.run_steps(2);
    assert!(h.query_by_label("3203, 3205").is_none(), "a page on the phone");
    assert!(h.query_by_role_and_label(Role::Button, MARK_A_TILE).is_none() && h.query_by_role_and_label(Role::Button, "Done").is_some());
    drop(h);
    let mut h = on_map("hl-bar-desktop", DESKTOP, sample(), no_network());
    let mark = h.get_by_role_and_label(Role::Button, MARK_A_TILE).rect();
    assert!(mark.bottom() > DESKTOP.y * 0.8, "at the bottom: {mark:?}");
    press_button(&mut h, MARK_A_TILE);
    h.run_steps(2);
    assert!(shows(&h, MARK_TITLE) && h.query_by_label("3203, 3205").is_some(), "the map pane marks in place, the list beside it");
    assert!(disabled(&h, MARK_A_TILE), "while marking");
    assert!(h.get_by_role_and_label(Role::Button, "Done").rect().left() >= map_rect(&h).left(), "the marking bar under the map");
}

#[test]
fn empty_states_name_add_buttons() {
    let mut h = on_highlights("hl-empty-add", PHONE, read_none(None));
    assert!(shows(&h, NO_TAGS) && shows(&h, NO_TAGS_HOW));
    assert!(NO_TAGS_HOW.starts_with("Tag all\u{2026}"), "names the button");
    to_markers(&mut h);
    assert!(shows(&h, NO_MARKERS) && shows(&h, NO_MARKERS_HOW));
    assert!(NO_MARKERS_HOW.starts_with("Mark a tile\u{2026}"));
}

/// A folder that can't be read: said, with why, and nothing offers an edit.
#[test]
fn unreadable_folder_is_read_only() {
    let mut h = on_highlights("hl-read-only", PHONE, read_none(Some("could not read Highlights: Permission denied")));
    use_menus(&mut h, Some(menus_with_tags()));
    assert!(shows(&h, READ_ONLY), "says nothing can be changed");
    assert!(h.query_by_role_and_label(Role::Button, TAG_ALL).is_none() && h.query_by_role_and_label(Role::Button, MARK_A_TILE).is_none());
    assert!(h.query_by_label_contains("Remove").is_none() && h.query_by_label_contains("Untag").is_none());
}

/// The editing scenes on the phone (`h`): no text past the screen's edges, the bars'
/// buttons on screen, and once edited (the top bar's Undo and count showing) no two tap
/// targets laid over each other (the account's chip over Undo, say).
pub(super) fn editing_scenes(h: &mut AppHarness, out: &mut Vec<String>) {
    use super::layout_tests::{buttons_on_screen, overflows, overlapping_targets};
    // The tabs with the fuller folder's counts fit (cut short if need be).
    set_read(h, shot_read());
    h.state_mut().as_mut().unwrap().screen = Screen::Highlights;
    h.run_steps(3);
    out.extend(overflows(h, "highlights tabs"));
    set_read(h, sample());
    use_menus(h, Some(menus_with_tags()));
    h.state_mut().as_mut().unwrap().screen = Screen::Highlights;
    h.run_steps(3);
    out.extend(overflows(h, "highlights tags"));
    out.extend(buttons_on_screen(h, "highlights tags", &[TAG_ALL]));
    tag_all(h, "testman");
    out.extend(overflows(h, "tag all"));
    out.extend(buttons_on_screen(h, "tag all", &["Done"]));
    // A tag made: the top bar gets its Undo and a count.
    press_label(h, "Testman. no menu options");
    h.run_steps(2);
    press_button(h, "Done");
    // Its Undo toast (laid over the list by design) taken down.
    h.state_mut().as_mut().unwrap().toasts.drop_snacks();
    h.run_steps(2);
    out.extend(overlapping_targets(h, "highlights tags, edited"));
    to_markers(h);
    out.extend(buttons_on_screen(h, "markers", &[MARK_A_TILE]));
    // Its place searched for, so its row is at the top of the list on any screen.
    let field = last_field(h);
    retype(h, field, "3232, 3232");
    press_label(h, "3210, 3200");
    h.run_steps(2);
    out.extend(overflows(h, "marker page"));
    // A page on a phone (with its way back); beside the list on a wide screen.
    let page = h.query_by_role_and_label(Role::Button, BACK_TO_LIST).is_some();
    out.extend(buttons_on_screen(h, "marker page", if page { &[MOVE, REMOVE, BACK_TO_LIST][..] } else { &[MOVE, REMOVE][..] }));
    press_button(h, MOVE);
    h.run_steps(2);
    tap_map(h, OPEN_PPT, 0.0);
    out.extend(overflows(h, "moving"));
    out.extend(buttons_on_screen(h, "moving", &[CANCEL, "Move to 3211, 3200"]));
    press_button(h, CANCEL);
    if page {
        press_button(h, BACK_TO_LIST);
    }
    h.run_steps(2);
    press_button(h, MARK_A_TILE);
    h.run_steps(2);
    tap_map(h, 0.0, 0.0);
    out.extend(overflows(h, "marking"));
    out.extend(buttons_on_screen(h, "marking", &["Done"]));
    h.key_press(egui::Key::Escape);
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
}

/// New game menus (a refresh) with fewer NPCs while Tag all is open: listed afresh from
/// them, never from the old ones' list.
#[test]
fn picker_follows_new_menus_with_fewer_tags() {
    let mut h = on_highlights("hl-tag-new-menus", DESKTOP, read_of(&files(&[], &[])));
    use_menus(&mut h, Some(menus_with_tags()));
    tag_all(&mut h, "test");
    assert!(h.query_by_label("Testguard. Attack").is_some());
    let fewer = |tags: Vec<osrs_menus::NpcTag>| Some(Arc::new(super::sample_menus(2778).with_npc_tags(Some(tags))));
    use_menus(&mut h, fewer(vec![npc("Testman tutor", ["Talk-to", "", "", "", ""])]));
    assert!(h.query_by_label("Testman tutor. Talk-to").is_some(), "the new menus' NPC");
    assert!(h.query_by_label("Testguard. Attack").is_none() && h.query_by_label("Testman. no menu options").is_none(), "none of the old");
    use_menus(&mut h, fewer(vec![npc("Testwick", ["Pickpocket", "", "", "", ""])]));
    assert!(h.query_by_label("Testwick. Pickpocket").is_some(), "again");
    assert!(h.query_by_label("Testman tutor. Talk-to").is_none());
    press_label(&mut h, "Testwick. Pickpocket");
    h.run_steps(2);
    assert_eq!(shown_now(&h).tags.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["Testwick"], "the right NPC tagged");
}

/// A mark made in the map's bar offers its Undo in that bar, in place of the hint (a
/// toast would cover the map on a small phone); a new pick, or leaving, ends it.
#[test]
fn bar_edit_undo_in_the_bar_not_over_the_map() {
    let _phone = crate::ui::widgets::phone_touch_for_test();
    let mut h = on_map("hl-bar-undo", vec2(288.0, 640.0), sample(), no_network());
    press_button(&mut h, MARK_A_TILE);
    h.run_steps(2);
    let t = tile_off_middle(&h, 0.0, 0.0);
    tap_map(&mut h, 0.0, 0.0);
    press_button(&mut h, &mark_label(t));
    h.run_steps(2);
    let text = format!("Marked tile {}, {}", t.x, t.y);
    assert_eq!(app(&h).highlights.snack_for_test(), Some(text.as_str()), "in the bar");
    assert!(app(&h).toasts.texts_for_test().is_empty(), "no toast over the map");
    let undo = h.get_by_role_and_label(Role::Button, &format!("Undo {text}")).rect();
    assert!(undo.top() > map_rect(&h).bottom() - 0.5, "under the map: {undo:?}");
    assert!(!shows(&h, &pick_hint()), "in place of the hint");
    super::bank_tests::tap(&mut h, undo.center(), egui::PointerButton::Primary);
    h.run_steps(3);
    assert!(!marker_at(&h, t.x, t.y, 0) && changes(&h) == 0, "the bar's Undo undoes the mark");
    assert_eq!(app(&h).highlights.snack_for_test(), None);
    assert!(shows(&h, &pick_hint()), "the hint back");
    // A new pick ends it.
    tap_map(&mut h, 0.0, 0.0);
    press_button(&mut h, &mark_label(t));
    h.run_steps(2);
    assert!(app(&h).highlights.snack_for_test().is_some());
    tap_map(&mut h, OPEN_PPT, 0.0);
    assert_eq!(app(&h).highlights.snack_for_test(), None, "a new pick ends it");
    assert!(shows(&h, &crate::ui::highlights::picked_line(tile_off_middle(&h, OPEN_PPT, 0.0), 0)));
    // Done leaves it behind too; an edit elsewhere still toasts.
    press_button(&mut h, "Done");
    h.run_steps(2);
    let cross = h.get_all_by_role(Role::Button).find(|n| n.accesskit_node().label().is_some_and(|l| l.starts_with("Remove "))).unwrap().rect().center();
    super::bank_tests::tap(&mut h, cross, egui::PointerButton::Primary);
    h.run_steps(2);
    assert_eq!(app(&h).toasts.texts_for_test().len(), 1, "a remove in the list toasts");
    assert_eq!(app(&h).highlights.snack_for_test(), None);
}

/// A move's Undo shows in the marker's bar after it.
#[test]
fn move_undo_in_the_marker_bar() {
    let mut h = on_map("hl-move-undo", PHONE, sample(), no_network());
    press_label(&mut h, "3210, 3200");
    h.run_steps(2);
    press_button(&mut h, MOVE);
    h.run_steps(2);
    tap_map(&mut h, OPEN_PPT, 0.0);
    press_button(&mut h, "Move to 3211, 3200");
    h.run_steps(2);
    assert_eq!(app(&h).highlights.snack_for_test(), Some("Moved tile 3210, 3200 to 3211, 3200"));
    assert!(app(&h).toasts.texts_for_test().is_empty());
    press_button(&mut h, "Undo Moved tile 3210, 3200 to 3211, 3200");
    h.run_steps(3);
    assert!(marker_at(&h, 3210, 3200, 1) && changes(&h) == 0);
}

/// The map never moves under the finger: a Mark (its Undo line in place of the hint), its
/// Undo, Move… begun and the move (its Undo line in the marker's bar) leave the map where
/// it was, on a phone and at 288 pt, from a session with no edit: the first edit (the
/// top bar's Undo and count) moves nothing either, the account's chip placed for them.
#[test]
fn map_stays_put_under_the_finger() {
    let _phone = crate::ui::widgets::phone_touch_for_test();
    for (tag, size) in [("hl-still-phone", (PHONE.x, PHONE.y)), ("hl-still-288", (288.0, 640.0))] {
        let mut h = super::layout_tests::phone_harness(tag, size);
        set_read(&mut h, sample());
        h.state_mut().as_mut().unwrap().screen = Screen::Highlights;
        h.run_steps(3);
        use_tiles(&mut h, tag, no_network());
        to_markers(&mut h);
        assert!(h.query_by_role_and_label(Role::Button, "Undo").is_none(), "{tag}: no edit yet (the top bar shows no Undo)");
        press_button(&mut h, MARK_A_TILE);
        h.run_steps(2);
        let dy = OPEN_PPT * 2.0;
        let t = tile_off_middle(&h, 0.0, dy);
        tap_map(&mut h, 0.0, dy);
        let before = map_rect(&h);
        press_button(&mut h, &mark_label(t));
        h.run_steps(2);
        assert!(app(&h).highlights.snack_for_test().is_some(), "{tag}: the Undo line");
        assert_eq!(map_rect(&h), before, "{tag}: after the Mark");
        assert_eq!(tile_off_middle(&h, 0.0, dy), t, "{tag}: the tile still under the finger");
        press_button(&mut h, &format!("Undo Marked tile {}, {}", t.x, t.y));
        h.run_steps(2);
        assert_eq!(map_rect(&h), before, "{tag}: after its Undo");
        press_button(&mut h, "Done");
        h.run_steps(2);
        press_label(&mut h, "3210, 3200");
        h.run_steps(2);
        let shown = map_rect(&h);
        press_button(&mut h, MOVE);
        h.run_steps(2);
        assert_eq!(map_rect(&h), shown, "{tag}: Move… begun");
        tap_map(&mut h, OPEN_PPT, 0.0);
        press_button(&mut h, "Move to 3211, 3200");
        h.run_steps(2);
        assert!(app(&h).highlights.snack_for_test().is_some(), "{tag}: the move's Undo line");
        assert_eq!(map_rect(&h), shown, "{tag}: after the move");
    }
}

/// An Undo toast left from an edit in the list never covers the map once marking or a
/// move begins: it goes (Undo is still in the top bar).
#[test]
fn list_toast_goes_when_marking_or_moving_begins() {
    let _phone = crate::ui::widgets::phone_touch_for_test();
    let mut h = on_map("hl-toast-goes", PHONE, sample(), no_network());
    let remove_first = |h: &mut AppHarness| {
        let cross = h.get_all_by_role(Role::Button).find(|n| n.accesskit_node().label().is_some_and(|l| l.starts_with("Remove "))).unwrap().rect().center();
        super::bank_tests::tap(h, cross, egui::PointerButton::Primary);
        h.run_steps(2);
        assert_eq!(app(h).toasts.texts_for_test().len(), 1, "the remove toasts");
    };
    remove_first(&mut h);
    press_button(&mut h, MARK_A_TILE);
    h.run_steps(2);
    assert!(app(&h).toasts.texts_for_test().is_empty(), "gone when marking begins: {:?}", app(&h).toasts.texts_for_test());
    press_button(&mut h, "Done");
    h.run_steps(2);
    remove_first(&mut h);
    press_label(&mut h, "3210, 3200");
    h.run_steps(2);
    assert_eq!(app(&h).toasts.texts_for_test().len(), 1, "a marker's map alone leaves it");
    press_button(&mut h, MOVE);
    h.run_steps(2);
    assert!(app(&h).toasts.texts_for_test().is_empty(), "gone when a move begins");
}

/// Why an edit was refused goes once what it was about is no longer shown: a new pick,
/// Done, Back or Escape, Move… begun on a marker.
#[test]
fn refusal_line_goes_with_what_it_was_about() {
    let mut fs = files(&[], &[("45_51_thl.json", &["0,54,18"])]);
    fs.push(("50_50_thl.json".into(), b"{".to_vec()));
    let mut h = on_map("hl-refusal-goes", DESKTOP, read_of(&fs), no_network());
    let refuse = |h: &mut AppHarness| {
        press_button(h, MARK_A_TILE);
        h.run_steps(2);
        let t = tile_off_middle(h, 0.0, 0.0);
        tap_map(h, 0.0, 0.0);
        press_button(h, &mark_label(t));
        h.run_steps(2);
        assert!(app(h).highlights.error_for_test().is_some_and(|e| e.contains("50_50_thl.json")), "refused");
    };
    refuse(&mut h);
    tap_map(&mut h, OPEN_PPT, 0.0);
    assert_eq!(app(&h).highlights.error_for_test(), None, "a new pick");
    let t = tile_off_middle(&h, OPEN_PPT, 0.0);
    press_button(&mut h, &mark_label(t));
    h.run_steps(2);
    assert!(app(&h).highlights.error_for_test().is_some());
    press_button(&mut h, "Done");
    h.run_steps(2);
    assert_eq!(app(&h).highlights.error_for_test(), None, "Done");
    refuse(&mut h);
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    assert_eq!(app(&h).highlights.error_for_test(), None, "Escape");
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    // Move… on a marker.
    press_label(&mut h, "2934, 3282");
    h.run_steps(2);
    h.state_mut().as_mut().unwrap().highlights.refuse_for_test("Testfile can't be edited");
    h.run_steps(2);
    assert!(shows(&h, "Testfile can't be edited"));
    press_button(&mut h, MOVE);
    h.run_steps(2);
    assert_eq!(app(&h).highlights.error_for_test(), None, "Move…");
    assert!(!shows(&h, "Testfile can't be edited"));
}

/// A tile picked is of the floor it was picked on: switching floor lets it go.
#[test]
fn floor_switch_lets_the_pick_go() {
    let mut h = on_map("hl-pick-floor", DESKTOP, sample(), no_network());
    press_button(&mut h, MARK_A_TILE);
    h.run_steps(2);
    tap_map(&mut h, 0.0, 0.0);
    assert!(!disabled(&h, &mark_label(tile_off_middle(&h, 0.0, 0.0))));
    floor_radio(&mut h, "Floor 2");
    assert!(disabled(&h, MARK_NONE) && shows(&h, &pick_hint()), "nothing picked on Floor 2");
}

/// Tag all lists NPC names with no empty sprite slot before them.
#[test]
fn picker_rows_without_sprites_have_no_slot() {
    let mut h = on_highlights("hl-tag-no-slot", DESKTOP, read_of(&files(&[], &[])));
    use_menus(&mut h, Some(menus_with_tags()));
    tag_all(&mut h, "testman tutor");
    let row = h.get_by_label("Testman tutor. Talk-to").rect();
    let text = h.output().shapes.iter().filter_map(|cs| match &cs.shape {
        egui::Shape::Text(t) if t.galley.text() == "Testman tutor" => Some(t.pos.x),
        _ => None,
    }).next().expect("the name painted");
    assert!(text - row.left() < crate::ui::widgets::row_min() / 2.0, "the name starts at the row's left: {} from it", text - row.left());
}

/// The editing scenes, each looked at by `look` (the wording sweep): Tag all, a marker's
/// map page, its move, marking a tile (the menus and folder left as they were found).
pub(super) fn editing_words(h: &mut AppHarness, look: &mut dyn FnMut(&AppHarness, &str)) {
    let menus = app(h).menus.index.clone();
    set_read(h, sample());
    use_menus(h, Some(menus_with_tags()));
    tag_all(h, "testman");
    look(h, "tag all");
    press_button(h, "Done");
    h.run_steps(2);
    to_markers(h);
    look(h, "tile markers editable");
    press_label(h, "3210, 3200");
    h.run_steps(2);
    look(h, "marker map");
    press_button(h, MOVE);
    h.run_steps(2);
    tap_map(h, OPEN_PPT, 0.0);
    look(h, "moving a marker");
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    if app(h).highlights.mode_for_test() != MapMode::View || map_shown(h) {
        h.key_press(egui::Key::Escape);
        h.run_steps(2);
    }
    press_button(h, MARK_A_TILE);
    h.run_steps(2);
    look(h, "marking");
    tap_map(h, 0.0, 0.0);
    look(h, "marking, a tile picked");
    for _ in 0..2 {
        h.key_press(egui::Key::Escape);
        h.run_steps(2);
    }
    let tags = tab_label(h, "NPC highlights");
    press_label(h, &tags);
    h.run_steps(2);
    use_menus(h, menus);
}

/// The editing scenes fit a 360 dp phone at 100 %, at 110 % (327 pt), in large text
/// (Interface size 125 %) and at 288 pt (360 dp at 125 % as laid out).
#[test]
fn editing_fits_360_and_large_text() {
    let _phone = crate::ui::widgets::phone_touch_for_test();
    let mut out = Vec::new();
    for (size, scale) in [((360.0, 800.0), 100), ((327.0, 727.0), 100), ((360.0, 800.0), 125), ((288.0, 640.0), 100)] {
        let mut h = super::layout_tests::phone_harness(&format!("hl-fit-{}-{scale}", size.0), size);
        use_tiles(&mut h, &format!("hl-fit-{}-{scale}", size.0), no_network());
        h.state_mut().as_mut().unwrap().display.settings.ui_scale = Some(scale);
        h.run_steps(3);
        editing_scenes(&mut h, &mut out);
    }
    assert!(out.is_empty(), "{} overflows:\n{}", out.len(), out.join("\n"));
}

// ---- Screenshots -----------------------------------------------------------------

/// A fuller folder for the review PNGs: six tags, markers in three regions, a kept file.
fn shot_read() -> Read {
    let mut fs = files(
        &["2|Testwick Elf|Talk-to|||||||||", BANKER, BANKER_BARE, GOBLIN, "2|Testmarket Clerk|Talk-to|Exchange|History|Sets||||||", "2|Testpond spot|Lure|Bait||||||||"],
        &[("45_51_thl.json", &["0,54,18", "0,55,18", "1,53,25"]), ("48_50_thl.json", &["0,20,51"]), ("50_50_thl.json", &["0,3,5", "1,10,0"])],
    );
    fs.push(("notes.txt".into(), b"mine".to_vec()));
    read_of(&fs)
}

#[test]
#[ignore = "renders with wgpu; run with --ignored to refresh the review PNGs"]
fn highlights_screenshots() {
    for (tag, size, ppp, suffix) in [("hl-shot-phone", PHONE, 2.0, "phone"), ("hl-shot-desktop", DESKTOP, 1.0, "desktop")] {
        let mut h = shot_harness(tag, size, ppp);
        set_read(&mut h, shot_read());
        h.state_mut().as_mut().unwrap().screen = Screen::Highlights;
        h.remove_cursor();
        h.run_steps(3);
        save(&mut h, &format!("hl-4.3-npc-{suffix}.png"));
        to_markers(&mut h);
        press_label(&mut h, "3203, 3205");
        h.remove_cursor();
        h.run_steps(3);
        save(&mut h, &format!("hl-4.3-markers-{suffix}.png"));
        set_read(&mut h, read_none(None));
        let tags = tab_label(&h, "NPC highlights");
        press_label(&mut h, &tags);
        h.remove_cursor();
        h.run_steps(2);
        save(&mut h, &format!("hl-4.3-empty-{suffix}.png"));
    }
}

#[test]
#[ignore = "renders with wgpu; run with --ignored to refresh the review PNGs"]
fn map_screenshots() {
    for (tag, size, ppp, suffix) in [("hl-map-shot-phone", PHONE, 2.0, "phone"), ("hl-map-shot-desktop", DESKTOP, 1.0, "desktop")] {
        let mut h = shot_harness(tag, size, ppp);
        set_read(&mut h, shot_read());
        use_pictures(&mut h, tag);
        h.state_mut().as_mut().unwrap().screen = Screen::Highlights;
        h.run_steps(2);
        to_markers(&mut h);
        press_label(&mut h, "2934, 3282");
        settle_map(&mut h);
        let at = map_rect(&h).center() + vec2(40.0, 30.0);
        h.hover_at(at);
        h.run_steps(3);
        save(&mut h, &format!("hl-4.5-map-{suffix}.png"));
    }
    let mut h = shot_harness("hl-map-shot-offline", PHONE, 2.0);
    set_read(&mut h, shot_read());
    use_tiles(&mut h, "hl-map-shot-offline", no_network());
    h.state_mut().as_mut().unwrap().screen = Screen::Highlights;
    h.run_steps(2);
    to_markers(&mut h);
    press_label(&mut h, "2934, 3282");
    step_until_painted(&mut h, OFFLINE_STRIP, true);
    settle_map(&mut h);
    h.remove_cursor();
    h.run_steps(2);
    save(&mut h, "hl-4.5-offline-phone.png");
}

/// Review PNGs of editing (`.superpowers/shots/editor/hl-5.6-*.png`, git-ignored), wide
/// (1280x800) and on a 360 dp phone at Interface size 125 % (288x640 pt): NPC highlights
/// with a tag, Tag all, the marking map with a tile picked, a move under way, and a
/// folder that can't be read. The map is drawn from made-up data (`pictures`).
#[test]
#[ignore = "renders with wgpu; run with --ignored to refresh the review PNGs"]
fn editing_screenshots() {
    let _phone = crate::ui::widgets::phone_touch_for_test();
    for (name, wide) in [("wide", true), ("288", false)] {
        let tag = format!("hl-5.6-shot-{name}");
        let mut h = if wide { shot_harness(&tag, DESKTOP, 1.0) } else { super::layout_tests::shot_at(&tag, (288.0, 640.0), 2.625 * 1.25) };
        use_pictures(&mut h, &tag);
        set_read(&mut h, shot_read());
        use_menus(&mut h, Some(menus_with_tags()));
        h.state_mut().as_mut().unwrap().screen = Screen::Highlights;
        h.run_steps(3);
        let shot = |h: &mut AppHarness, what: &str| {
            h.remove_cursor();
            h.run_steps(3);
            save(h, &format!("hl-5.6-{what}-{name}.png"));
        };
        // A tag made here, with its Undo toast.
        tag_all(&mut h, "testman");
        press_label(&mut h, "Testman. no menu options");
        h.run_steps(2);
        shot(&mut h, "picker");
        press_button(&mut h, "Done");
        h.run_steps(2);
        shot(&mut h, "tags");
        to_markers(&mut h);
        press_button(&mut h, MARK_A_TILE);
        h.run_steps(2);
        tap_map(&mut h, 2.0 * OPEN_PPT, -OPEN_PPT);
        settle_map(&mut h);
        shot(&mut h, "mark-pick");
        let t = tile_off_middle(&h, 2.0 * OPEN_PPT, -OPEN_PPT);
        press_button(&mut h, &mark_label(t));
        h.run_steps(2);
        shot(&mut h, "mark-undo");
        for _ in 0..2 {
            h.key_press(egui::Key::Escape);
            h.run_steps(2);
        }
        press_label(&mut h, "2934, 3282");
        h.run_steps(2);
        press_button(&mut h, MOVE);
        h.run_steps(2);
        tap_map(&mut h, OPEN_PPT, -OPEN_PPT);
        settle_map(&mut h);
        shot(&mut h, "move");
        h.key_press(egui::Key::Escape);
        h.run_steps(2);
        set_read(&mut h, read_none(Some("could not read Highlights: Permission denied")));
        shot(&mut h, "read-only");
    }
}

/// Settings › Map › "Show map symbols": on by default, so the map draws symbols; unticked, it
/// draws none, and a new app on the same folder reads it as off.
#[test]
fn show_map_symbols_is_on_by_default_and_kept() {
    const SHOW: &str = "Show map symbols";
    const HINT: &str = "Trees, rocks, ladders and other small drawings on the Highlights map.";
    let toggled = |h: &AppHarness| h.get_all_by_label(SHOW).find_map(|n| n.accesskit_node().toggled()).unwrap_or_else(|| panic!("no {SHOW:?} switch"));
    let dir = scratch_current("map-symbols");
    let reopen = |dir: &std::path::Path| {
        let dir = dir.to_path_buf();
        with_app_made(Harness::builder().with_size(egui::vec2(1280.0, 800.0)), move |ctx| open_dir(ctx, dir))
    };
    let mut h = reopen(&dir);
    wait_sync_idle(&mut h);
    h.state_mut().as_mut().unwrap().screen = Screen::Highlights;
    h.run_steps(3);
    assert!(app(&h).drawn_map.symbols(), "the map draws symbols by default");
    h.state_mut().as_mut().unwrap().screen = Screen::Settings;
    h.run_steps(3);
    assert_eq!(toggled(&h), egui::accesskit::Toggled::True, "on by default");
    assert!(h.query_by_label(HINT).is_some(), "its hint");
    // In the Map section, above the download: under its heading, before its button.
    let y = |h: &AppHarness, label: &str| h.get_all_by_label(label).next().unwrap_or_else(|| panic!("no {label:?}")).rect().center().y;
    let (heading, show, download) = (y(&h, "Map"), y(&h, SHOW), y(&h, crate::ui::settings::DOWNLOAD_MAP));
    assert!(heading < show && show < download, "under Map, above the download: {heading} < {show} < {download}");
    press_label(&mut h, SHOW);
    h.run_steps(2);
    assert_eq!(toggled(&h), egui::accesskit::Toggled::False);
    assert!(!app(&h).display.settings.map_symbols);
    crate::test_support::wait_until("the setting is saved", || {
        h.run_steps(1);
        !app(&h).saved_display().map_symbols
    });
    h.state_mut().as_mut().unwrap().screen = Screen::Highlights;
    h.run_steps(3);
    assert!(!app(&h).drawn_map.symbols(), "the map draws no symbols once off");
    drop(h);
    let mut again = reopen(&dir);
    wait_sync_idle(&mut again);
    assert!(!app(&again).display.settings.map_symbols, "read as off by a new app");
    again.state_mut().as_mut().unwrap().screen = Screen::Settings;
    again.run_steps(3);
    assert_eq!(toggled(&again), egui::accesskit::Toggled::False);
    again.state_mut().as_mut().unwrap().screen = Screen::Highlights;
    again.run_steps(3);
    assert!(!app(&again).drawn_map.symbols());
}

/// The app at `size` on Settings, its map drawn from `fetch` with cache [`PICTURES`] the
/// newest and already opened (so only regions are asked for).
fn settings_with_map(tag: &str, fetch: Arc<dyn osrs_map::Fetch>) -> AppHarness {
    let mut h = harness(tag, DESKTOP);
    use_tiles_with(&mut h, tag, fetch, newest(Some(PICTURES)));
    osrs_map::Store::new(&tiles_dir(tag), pictures()).versions(Some(PICTURES)).unwrap();
    h.state_mut().as_mut().unwrap().screen = Screen::Settings;
    h.run_steps(3);
    h
}

/// Presses "Download the whole map" once what is on disk is counted: the count's line,
/// shown above the button as it lands, would move the button from under the press.
fn press_download(h: &mut AppHarness) {
    crate::test_support::wait_until("what is on disk counted", || {
        h.run_steps(1);
        app(h).drawn_map.counted_for_test()
    });
    h.run_steps(1);
    press_label(h, crate::ui::settings::DOWNLOAD_MAP);
}

/// Steps until a region's request waits at `gate` (the download running, planned) and
/// `label`, the count that makes, and Stop are shown: states the gate holds, not ones
/// that pass.
fn step_until_held(h: &mut AppHarness, gate: &crate::test_support::Gate, label: &str) {
    crate::test_support::wait_until(&format!("a request at the gate, {label:?} and Stop shown"), || {
        // Held before the frame is drawn: the frame shows the state the gate holds.
        let held = gate.reached();
        h.run_steps(1);
        held && h.query_by_label(label).is_some() && h.query_by_label("Stop").is_some()
    });
}

/// Steps until `label` is (or, with `shown` false, isn't) in the tree.
fn step_until_label(h: &mut AppHarness, label: &str, shown: bool) {
    crate::test_support::wait_until(&format!("{label:?} shown: {shown}"), || {
        h.run_steps(1);
        h.query_by_label(label).is_some() == shown
    });
}

/// Settings › Map: "Download the whole map" with its hint; while it runs, how many
/// regions are in and Stop; stopped, the button again with the count; tapped again, the
/// done line.
#[test]
fn download_the_whole_map_in_settings() {
    use crate::ui::settings::{download_done, regions_text, DOWNLOAD_HINT, DOWNLOAD_MAP};
    static GATE: crate::test_support::Gate = crate::test_support::Gate::new();
    let total = PICTURE_RX.count() * PICTURE_RY.count();
    let mut h = settings_with_map("map-download", Watched::new(pictures(), Some(&GATE)));
    step_until_label(&mut h, DOWNLOAD_HINT, true);
    assert!(h.query_all_by_role_and_label(Role::Button, DOWNLOAD_MAP).next().is_some());
    press_download(&mut h);
    // The first region asked for waits at the gate: planned, and none read yet (the probe,
    // 50_50, is on disk and read last). Not the count before the plan, which is the old
    // one for a frame or two.
    step_until_held(&mut h, &GATE, &regions_text(0, total));
    assert!(h.query_by_label(DOWNLOAD_MAP).is_none(), "no button while it runs");
    press_label(&mut h, "Stop");
    step_until_label(&mut h, DOWNLOAD_MAP, true);
    assert!(h.query_by_label(&regions_text(1, total)).is_some(), "what is on disk, under the button");
    assert!(h.query_by_label("Stop").is_none());
    GATE.open();
    press_label(&mut h, DOWNLOAD_MAP);
    step_until_label(&mut h, &download_done(PICTURES), true);
    assert!(h.query_by_label(DOWNLOAD_MAP).is_none() && h.query_by_label(DOWNLOAD_HINT).is_none());
}

/// The last frame's filled rects of `colour`.
fn filled_rects(h: &AppHarness, colour: egui::Color32) -> Vec<Rect> {
    fn walk(s: &egui::Shape, colour: egui::Color32, out: &mut Vec<Rect>) {
        match s {
            egui::Shape::Rect(r) if r.fill == colour => out.push(r.rect),
            egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, colour, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    for cs in &h.output().shapes {
        walk(&cs.shape, colour, &mut out);
    }
    out
}

/// While the download runs, Settings asks for a repaint now and then, so its count moves
/// though the download's jobs ask for none (they feed no other screen); stopped, it asks
/// for none (PR-1, round 5). (Other parts of the app may ask meanwhile: only Settings'
/// own requests are looked at.)
#[test]
fn settings_refreshes_the_download_count_while_it_runs() {
    use crate::ui::settings::{regions_text, DOWNLOAD_MAP};
    static GATE: crate::test_support::Gate = crate::test_support::Gate::new();
    let total = PICTURE_RX.count() * PICTURE_RY.count();
    let settings_asked = |h: &AppHarness| h.ctx.repaint_causes().iter().any(|c| c.file.replace('\\', "/").ends_with("ui/settings.rs"));
    let mut h = settings_with_map("map-download-refresh", Watched::new(pictures(), Some(&GATE)));
    step_until_label(&mut h, DOWNLOAD_MAP, true);
    press_download(&mut h);
    step_until_held(&mut h, &GATE, &regions_text(0, total));
    // repaint_causes() tells the frame before the last: with a fast worker the last may be
    // the first Running frame, after the click frame that asked for nothing. One more
    // frame, the gate holding the state, so a Running frame's requests are the ones read.
    h.run_steps(1);
    assert!(settings_asked(&h), "a refresh asked while it runs: {:?}", h.ctx.repaint_causes());
    press_label(&mut h, "Stop");
    step_until_label(&mut h, DOWNLOAD_MAP, true);
    h.run_steps(1);
    assert!(!settings_asked(&h), "none once stopped: {:?}", h.ctx.repaint_causes());
    GATE.open();
}

/// The download's progress bar fills in the theme's gold, which stands out from its dark
/// track (6.9:1), not in the selection fill (1.44:1).
#[test]
fn download_progress_bar_fills_in_gold() {
    use crate::ui::settings::{regions_text, DOWNLOAD_MAP};
    static GATE: crate::test_support::Gate = crate::test_support::Gate::new();
    let total = PICTURE_RX.count() * PICTURE_RY.count();
    // The first region comes in, the second waits at the gate: one in.
    let mut h = settings_with_map("map-download-bar", Watched::gated_after(pictures(), &GATE, 1));
    step_until_label(&mut h, DOWNLOAD_MAP, true);
    press_download(&mut h);
    step_until_held(&mut h, &GATE, &regions_text(1, total));
    let count = h.get_by_label(&regions_text(1, total)).rect();
    let bar: Vec<Rect> = filled_rects(&h, theme::GOLD).into_iter().filter(|r| r.bottom() <= count.top() + 0.5 && r.left() >= count.left() - 0.5 && r.width() > 0.0).collect();
    assert!(!bar.is_empty(), "a gold fill above the count");
    // Stopped while held: let go first, the rest would come in and take Stop away.
    press_label(&mut h, "Stop");
    GATE.open();
}

/// A fresh install (no map version on disk): while the first download plans (the map's
/// list of regions is fetched), it says so with a spinner, not "0 of 0 regions"; stopped
/// offline before anything came in, it says only that it stopped.
#[test]
fn download_says_what_it_does_before_its_first_plan() {
    use crate::ui::settings::{regions_text, DOWNLOAD_MAP, DOWNLOAD_OFFLINE, DOWNLOAD_OFFLINE_NOTHING, DOWNLOAD_PLANNING};
    static GATE: crate::test_support::Gate = crate::test_support::Gate::new();
    /// The reference tables wait at the gate, then fail as offline.
    struct HeldTables(&'static crate::test_support::Gate);
    impl osrs_map::Fetch for HeldTables {
        fn reference_table(&self, _: u32, _: u32) -> Result<Vec<u8>, osrs_js5::Js5Error> {
            self.0.pass();
            Err(osrs_js5::Js5Error::Http("no network".into()))
        }
        fn group(&self, _: u32, _: u32, _: &osrs_js5::GroupInfo) -> Result<Vec<u8>, osrs_js5::Js5Error> {
            Err(osrs_js5::Js5Error::Http("no network".into()))
        }
    }
    let tag = "map-download-first";
    let mut h = harness(tag, DESKTOP);
    use_tiles_with(&mut h, tag, Arc::new(HeldTables(&GATE)), newest(Some(PICTURES)));
    h.state_mut().as_mut().unwrap().screen = Screen::Settings;
    step_until_label(&mut h, DOWNLOAD_MAP, true);
    press_download(&mut h);
    step_until_label(&mut h, DOWNLOAD_PLANNING, true);
    assert!(h.query_by_label(&regions_text(0, 0)).is_none(), "no count before the plan");
    assert!(h.query_by_label("Stop").is_some());
    GATE.open();
    step_until_label(&mut h, DOWNLOAD_OFFLINE_NOTHING, true);
    assert!(h.query_by_label(DOWNLOAD_OFFLINE).is_none(), "nothing downloaded, so nothing said kept");
}

/// Offline, the download stops and says so, the button offered again.
#[test]
fn download_the_whole_map_offline_says_stopped() {
    use crate::ui::settings::{DOWNLOAD_MAP, DOWNLOAD_OFFLINE};
    let fetch = pictures();
    fetch.set_offline_to(5, true);
    let mut h = settings_with_map("map-download-offline", fetch);
    step_until_label(&mut h, DOWNLOAD_MAP, true);
    press_download(&mut h);
    step_until_label(&mut h, DOWNLOAD_OFFLINE, true);
    assert!(h.query_all_by_role_and_label(Role::Button, DOWNLOAD_MAP).next().is_some(), "tap again to go on");
}

/// A map file that can't be written stops the download and says so.
#[test]
fn download_the_whole_map_that_cant_be_saved_says_stopped() {
    use crate::ui::settings::{DOWNLOAD_MAP, DOWNLOAD_SAVE_FAILED};
    let mut h = settings_with_map("map-download-save", pictures());
    let groups = tiles_dir("map-download-save").join("map/groups");
    std::fs::remove_dir_all(&groups).unwrap();
    std::fs::write(&groups, b"not a folder").unwrap();
    step_until_label(&mut h, DOWNLOAD_MAP, true);
    press_download(&mut h);
    step_until_label(&mut h, DOWNLOAD_SAVE_FAILED, true);
    assert!(h.query_all_by_role_and_label(Role::Button, DOWNLOAD_MAP).next().is_some(), "tap again to try again");
}
