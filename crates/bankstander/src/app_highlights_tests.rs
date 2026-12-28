//! The Highlights screen driven headless (egui_kittest; synthetic input into the app's
//! own queue only), on scratch copies of the test fixtures with a synthesised
//! `Highlights/` read put in the open workspace.

use super::bank_tests::{retype, wait_sync_idle};
use super::*;
use crate::session::HighlightsRead;
use crate::ui::highlights::{BUILD_MENUS, GROUND_LINE, KEPT_HEAD, MARKERS_UNREADABLE, NO_MARKERS, NO_TAGS, NO_TAGS_HOW, TAGS_UNREADABLE};
use eframe::egui::accesskit::Role;
use osrs_formats::Highlights;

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

pub(super) fn read_of(files: &[(String, Vec<u8>)]) -> Arc<HighlightsRead> {
    Arc::new(HighlightsRead::Read(Highlights::from_files(files.iter().map(|(n, d)| (n.as_str(), d.as_slice())))))
}

const BANKER: &str = "2|Banker|Talk-to||Bank|Collect||||||";
const BANKER_BARE: &str = "2|Banker|||||||||";
const GOBLIN: &str = "2|Goblin (level-2)||Attack||||||||";

/// Two regions: (50, 50) with two markers (one upstairs), (45, 51) with one.
fn sample() -> Arc<HighlightsRead> {
    read_of(&files(&[BANKER, BANKER_BARE, GOBLIN], &[("50_50_thl.json", &["0,3,5", "1,10,0"]), ("45_51_thl.json", &["0,54,18"])]))
}

/// Puts `read` in the open workspace.
pub(super) fn set_read(h: &mut AppHarness, read: Arc<HighlightsRead>) {
    h.state_mut().as_mut().unwrap().ws.as_mut().unwrap().highlights = read;
    h.run_steps(2);
}

/// The app at `size` with `read` open on the Highlights screen.
fn on_highlights(tag: &str, size: egui::Vec2, read: Arc<HighlightsRead>) -> AppHarness {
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

fn to_markers(h: &mut AppHarness) {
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
    assert!(h.query_by_label_contains("Remove").is_none(), "nothing removable yet");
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
    h.state_mut().as_mut().unwrap().menus.index = Some(Arc::new(super::sample_menus(2778)));
    h.run_steps(2);
    assert!(!shows(&h, BUILD_MENUS));
    assert!(shows(&h, "Around 3232, 3232"), "still by position (no labels yet), not regrouped");
}

#[test]
fn empty_states_both_tabs() {
    let mut h = on_highlights("hl-empty", PHONE, Arc::new(HighlightsRead::Read(Highlights::default())));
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
    let why = "could not read /data/Highlights: Permission denied";
    let h = on_highlights("hl-unreadable", PHONE, Arc::new(HighlightsRead::Unreadable(why.into())));
    assert!(h.query_by_label_contains("can't be read").is_some_and(|n| text_of(&n).contains(why)), "says it can't be read, and why");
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
    to_markers(&mut h);
    for t in ["50_50_thl.json", "51_50_thl.json", "52_50_thl.json", "over 1 MiB, not read", "notes.txt"] {
        assert!(muted(&h, t), "{t:?} listed muted");
    }
    assert!(h.query_by_label_contains("51_50_thl.json, can't be read: ").is_some(), "read out with why");
    assert!(!shows(&h, "groups_hl.json"), "the tags' file under NPC highlights only");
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
    let mut h = on_highlights("hl-select", PHONE, sample());
    to_markers(&mut h);
    assert!(!toggled(&h, "3210, 3200"));
    press_label(&mut h, "3210, 3200");
    h.run_steps(2);
    assert!(toggled(&h, "3210, 3200"), "the tapped row is selected");
    // Markers are in file order: 45_51's first.
    assert_eq!(app(&h).highlights.selected_for_test(), Some(2));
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
    // A new read (the folder changed) drops the selection: its markers may differ.
    press_label(&mut h, "3210, 3200");
    h.run_steps(2);
    set_read(&mut h, sample());
    assert_eq!(app(&h).highlights.selected_for_test(), None);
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

// ---- Screenshots -----------------------------------------------------------------

/// A fuller folder for the review PNGs: six tags, markers in three regions, a kept file.
fn shot_read() -> Arc<HighlightsRead> {
    let mut fs = files(
        &["2|Anti-Santa|Talk-to|||||||||", BANKER, BANKER_BARE, GOBLIN, "2|Grand Exchange Clerk|Talk-to|Exchange|History|Sets||||||", "2|Rod Fishing spot|Lure|Bait||||||||"],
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
        set_read(&mut h, Arc::new(HighlightsRead::Read(Highlights::default())));
        let tags = tab_label(&h, "NPC highlights");
        press_label(&mut h, &tags);
        h.remove_cursor();
        h.run_steps(2);
        save(&mut h, &format!("hl-4.3-empty-{suffix}.png"));
    }
}
