//! The game-file parsers never panic on bad bytes (FNS-1): every truncation, every
//! flipped byte and seeded random edits of the real-shaped fixtures are refused or read,
//! never a panic. `OSRS_MUTATIONS=<n>` runs a longer sweep (see osrs-mutate).

use osrs_formats::{apply_edits, options_line, read_tags, region_of, same_tag, tag_line, Highlights, KeptWhy, LineEdit, Prefs, SwapFile};
use osrs_mutate::assert_no_panic;

const SWAPS: &[u8] = include_bytes!("fixtures/swaps_u0.dat");
const SWAPS_ALT: &[u8] = include_bytes!("fixtures/swapsalt_u0.dat");
const PREFS: [&[u8]; 3] =
    [include_bytes!("fixtures/prefs_u0.dat"), include_bytes!("fixtures/prefs_u10.dat"), include_bytes!("fixtures/prefs_pc.dat")];

/// What the app does with a swap file it reads: parse (strict and any version), then
/// write it back.
fn swaps(b: &[u8]) {
    let _ = SwapFile::version_of(b);
    let _ = SwapFile::parse(b);
    if let Ok(f) = SwapFile::parse_any_version(b) {
        let _ = f.unknown_version();
        let _ = f.to_bytes();
    }
}

#[test]
fn no_panic_entryswaps() {
    assert_no_panic("entryswaps", &[SWAPS], swaps);
}

#[test]
fn no_panic_entryswapsalt() {
    assert_no_panic("entryswapsalt", &[SWAPS_ALT], swaps);
}

/// What the app does with a preferences2 it reads: parse (strict and any version), read
/// a string straight from the bytes, the bank tags and hidden ground items, write back.
#[test]
fn no_panic_preferences2() {
    assert_no_panic("preferences2", &PREFS, |b| {
        let _ = Prefs::version_of(b);
        let _ = Prefs::read_str(b, 0x057a);
        let _ = Prefs::parse(b);
        if let Ok(p) = Prefs::parse_any_version(b) {
            let _ = read_tags(&p);
            let _ = p.hidden_ground_items();
            let _ = p.highlighted_ground_items();
            let _ = p.to_bytes();
            let _ = Prefs::merge(&p, &p, &p);
        }
    });
}

/// Highlights files, synthesised: both shapes the model reads, under their own names.
#[test]
fn no_panic_highlights() {
    let groups: &[u8] = br#"{"6":["2|Banker|Talk-to||Bank|Collect||||||","2|Goblin (level-2)||Attack||||||||"],"0":[1,null,{}]}"#;
    let tiles: &[u8] = br#"{"6":["1,3,5","0,63,63"]}"#;
    assert_no_panic("highlights", &[groups, tiles], |b| {
        let h = Highlights::from_files([("groups_hl.json", b), ("50_50_thl.json", b), ("other.json", b)]);
        for t in &h.tags {
            let _ = options_line(&t.options);
        }
        // Edits into what was read: refused, or written as JSON the view reads again.
        let edit = |file: &str, line: &str| LineEdit { file: file.into(), line: line.into() };
        let tag = tag_line("Testguard", &["Talk-to"]).unwrap();
        let add = [edit("groups_hl.json", &tag), edit("50_50_thl.json", "2,9,9")];
        let remove = [edit("groups_hl.json", "2|Banker|Talk-to||Bank|Collect||||||"), edit("50_50_thl.json", "1,3,5")];
        let files = [("groups_hl.json", b), ("50_50_thl.json", b)];
        if let Ok(out) = apply_edits(files, &add, &remove) {
            for (file, data) in &out {
                let h = Highlights::from_files([(file.as_str(), data.as_slice())]);
                assert!(!h.kept.iter().any(|k| matches!(k.why, KeptWhy::Unparsable(_) | KeptWhy::TooLarge)), "{file}: {:?}", h.kept);
                let tagged = h.tags.iter().any(|t| same_tag(t, "Testguard", &["Talk-to"]));
                assert!(tagged || h.markers.iter().any(|m| (m.plane, m.x, m.y) == (2, 3209, 3209)), "{file}: the add is there");
            }
        }
    });
}

/// A file name is input too.
#[test]
fn no_panic_region_of() {
    assert_no_panic("region_of", &[b"50_50_thl.json"], |b| {
        let _ = region_of(&String::from_utf8_lossy(b));
    });
}
