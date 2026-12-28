//! The client's `Highlights/` folder, read for showing: NPC tag-alls (`groups_hl.json`)
//! and tile markers (`<rx>_<ry>_thl.json`). Nothing here writes: what carries the folder
//! moves its bytes untouched, and what this model doesn't understand is listed as kept.

use serde::de::{Deserializer, MapAccess, Visitor};
use serde_json::{Map, Value};
use std::fmt;

/// The largest file parsed; a bigger one is listed as [`KeptWhy::TooLarge`].
const MAX_FILE: usize = 1 << 20;
/// The NPC tags' file.
const GROUPS: &str = "groups_hl.json";
/// The one key the game keeps the player's entries under.
const SLOT: &str = "6";
/// An NPC's menu option slots.
const OPTIONS: usize = 10;

/// A tagged NPC (tag-all). Its name and its options together are its identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagAll {
    /// Stable identity for editing: the whole stored line.
    pub key: String,
    /// The line exactly as stored.
    pub line: String,
    /// The name the game shows, combat level included.
    pub name: String,
    /// The ten menu option slots in order, empty ones kept; missing ones are empty.
    pub options: Vec<String>,
}

/// A marked tile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TileMarker {
    /// Stable identity for editing: `<file>|<line>`.
    pub key: String,
    /// The line exactly as stored.
    pub line: String,
    pub plane: u8,
    /// World position.
    pub x: i32,
    pub y: i32,
}

/// Why something in the folder isn't shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeptWhy {
    /// A file the model doesn't read.
    Unknown,
    /// A file it reads that isn't valid JSON, not an object, or has a key twice, and why.
    Unparsable(String),
    /// Over 1 MiB: not parsed.
    TooLarge,
    /// Parts of a read file that are not shown: `lines` in its lists (under a key other
    /// than "6", of another tag kind, or not of the known shape) and `entries` that aren't
    /// lists at all (a key whose value is text, a number, an object or null).
    OtherLines { lines: usize, entries: usize },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kept {
    pub file: String,
    pub why: KeptWhy,
}

/// The folder's highlights.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Highlights {
    /// In file order.
    pub tags: Vec<TagAll>,
    /// By file name, then line order.
    pub markers: Vec<TileMarker>,
    /// By file name.
    pub kept: Vec<Kept>,
}

impl Highlights {
    /// Reads the folder's files, each its name (without the folder) and bytes.
    pub fn from_files<'a>(files: impl IntoIterator<Item = (&'a str, &'a [u8])>) -> Highlights {
        let mut files: Vec<_> = files.into_iter().collect();
        files.sort_by_key(|(name, _)| *name);
        let mut out = Highlights::default();
        for (name, data) in files {
            if let Some(why) = out.read_file(name, data) {
                out.kept.push(Kept { file: name.to_string(), why });
            }
        }
        out
    }

    /// Adds `file`'s entries; why some or all of it isn't shown, if so.
    fn read_file(&mut self, file: &str, data: &[u8]) -> Option<KeptWhy> {
        let region = region_of(file);
        if region.is_none() && file != GROUPS {
            return Some(KeptWhy::Unknown);
        }
        if data.len() > MAX_FILE {
            return Some(KeptWhy::TooLarge);
        }
        let keys = match object(data) {
            Ok(keys) => keys,
            Err(why) => return Some(KeptWhy::Unparsable(why)),
        };
        let (mut other, mut entries) = (0, 0);
        for (key, value) in &keys {
            let Value::Array(lines) = value else {
                entries += 1;
                continue;
            };
            if key != SLOT {
                other += lines.len();
                continue;
            }
            for line in lines {
                let shown = line.as_str().is_some_and(|line| match region {
                    Some(region) => tile(file, region, line).map(|m| self.markers.push(m)).is_some(),
                    None => tag(line).map(|t| self.tags.push(t)).is_some(),
                });
                other += usize::from(!shown);
            }
        }
        (other + entries > 0).then_some(KeptWhy::OtherLines { lines: other, entries })
    }
}

/// The JSON object `data` holds (a UTF-8 byte order mark before it ignored), or why there
/// is none. A key written twice is refused: keeping one would drop the other's lines.
fn object(data: &[u8]) -> Result<Map<String, Value>, String> {
    struct Keys;
    impl<'de> Visitor<'de> for Keys {
        /// `None`: a key came twice.
        type Value = Option<Map<String, Value>>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("an object")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut entries: A) -> Result<Self::Value, A::Error> {
            let mut keys = Map::new();
            let mut twice = false;
            // Read to the end either way, so broken JSON is reported as that.
            while let Some((key, value)) = entries.next_entry::<String, Value>()? {
                twice |= keys.insert(key, value).is_some();
            }
            Ok((!twice).then_some(keys))
        }
    }
    let data = data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(data);
    let mut json = serde_json::Deserializer::from_slice(data);
    let keys = json.deserialize_map(Keys).and_then(|keys| json.end().map(|()| keys));
    keys.map_err(|e| e.to_string())?.ok_or_else(|| "duplicate key".to_string())
}

/// An NPC's tag line, `2|<name>|<option slots>`.
fn tag(line: &str) -> Option<TagAll> {
    let mut parts = line.split('|');
    if parts.next() != Some("2") {
        return None;
    }
    let name = parts.next().filter(|n| !n.is_empty())?;
    let mut options: Vec<String> = parts.map(str::to_string).collect();
    if options.len() > OPTIONS {
        return None;
    }
    options.resize(OPTIONS, String::new());
    Some(TagAll { key: line.to_string(), line: line.to_string(), name: name.to_string(), options })
}

/// A number written in digits only (no sign or space), up to `max`.
fn number(s: &str, max: u8) -> Option<u8> {
    if !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok().filter(|n| *n <= max)
}

/// A tile line, `<plane>,<x>,<y>` with x and y within region `(rx, ry)`.
fn tile(file: &str, (rx, ry): (u8, u8), line: &str) -> Option<TileMarker> {
    let mut parts = line.split(',');
    let plane = number(parts.next()?, 3)?;
    let x = number(parts.next()?, 63)?;
    let y = number(parts.next()?, 63)?;
    if parts.next().is_some() {
        return None;
    }
    let world = |region: u8, within: u8| i32::from(region) * 64 + i32::from(within);
    Some(TileMarker { key: format!("{file}|{line}"), line: line.to_string(), plane, x: world(rx, x), y: world(ry, y) })
}

/// The map region `(rx, ry)` whose tile markers `file` holds, if it is `<rx>_<ry>_thl.json`.
pub fn region_of(file: &str) -> Option<(u8, u8)> {
    let (rx, ry) = file.strip_suffix("_thl.json")?.split_once('_')?;
    // As the game writes them: no leading zeros.
    let part = |s: &str| (s == "0" || !s.starts_with('0')).then(|| number(s, u8::MAX)).flatten();
    Some((part(rx)?, part(ry)?))
}

/// What a floor is called.
pub fn floor_name(plane: u8) -> String {
    match plane {
        0 => "Ground".to_string(),
        n => format!("Floor {n}"),
    }
}

/// An NPC's menu options on one line.
pub fn options_line(options: &[String]) -> String {
    let named: Vec<&str> = options.iter().map(String::as_str).filter(|o| !o.is_empty()).collect();
    if named.is_empty() {
        "no menu options".to_string()
    } else {
        named.join(" · ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(files: &[(&str, &str)]) -> Highlights {
        Highlights::from_files(files.iter().map(|(n, d)| (*n, d.as_bytes())))
    }

    fn groups(lines: &[&str]) -> String {
        serde_json::json!({ "6": lines }).to_string()
    }

    fn kept(file: &str, why: KeptWhy) -> Kept {
        Kept { file: file.into(), why }
    }

    const BANKER: &str = "2|Banker|Talk-to||Bank|Collect||||||";
    const BARE_BANKER: &str = "2|Banker||||||||||";

    #[test]
    fn groups_line_keeps_empty_slots() {
        let goblin = "2|Goblin (level-2)||Attack||||||||";
        let h = read(&[("groups_hl.json", &groups(&[BANKER, goblin]))]);
        assert_eq!(h.tags[0].name, "Banker");
        assert_eq!(h.tags[0].options, ["Talk-to", "", "Bank", "Collect", "", "", "", "", "", ""]);
        assert_eq!((h.tags[0].line.as_str(), h.tags[0].key.as_str()), (BANKER, BANKER));
        assert_eq!(h.tags[1].name, "Goblin (level-2)");
        assert_eq!(h.tags[1].options.len(), 10);
        assert_eq!(&h.tags[1].options[..2], ["", "Attack"]);
        assert!(h.kept.is_empty() && h.markers.is_empty());
        assert_eq!(options_line(&h.tags[0].options), "Talk-to · Bank · Collect");
    }

    #[test]
    fn two_bankers_are_two_entries() {
        let h = read(&[("groups_hl.json", &groups(&[BANKER, BARE_BANKER]))]);
        assert_eq!(h.tags.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["Banker", "Banker"]);
        assert_ne!(h.tags[0].key, h.tags[1].key);
        assert_eq!(options_line(&h.tags[1].options), "no menu options");
    }

    #[test]
    fn other_keys_and_kinds_kept_not_shown() {
        let data = serde_json::json!({
            "0": [BANKER, BANKER],
            "3": "odd",
            "6": ["1|Banker|Talk-to|||||||||", BANKER, "2", "2||Talk-to", 7, null],
        })
        .to_string();
        let h = read(&[("groups_hl.json", &data)]);
        assert_eq!(h.tags.len(), 1);
        assert_eq!(h.kept, [kept("groups_hl.json", KeptWhy::OtherLines { lines: 7, entries: 1 })]);
        for odd in [r#"{"6":"text"}"#, r#"{"6":{"a":[]}}"#, r#"{"6":null}"#] {
            assert_eq!(read(&[("groups_hl.json", odd)]).kept, [kept("groups_hl.json", KeptWhy::OtherLines { lines: 0, entries: 1 })], "{odd}");
        }
        for empty in ["{}", r#"{"6":[]}"#, r#"{"0":[]}"#] {
            assert_eq!(read(&[("groups_hl.json", empty)]), Highlights::default(), "{empty}");
        }
    }

    #[test]
    fn tile_world_position() {
        let h = read(&[("50_50_thl.json", r#"{"6":["1,3,5"]}"#)]);
        let want = TileMarker { key: "50_50_thl.json|1,3,5".into(), line: "1,3,5".into(), plane: 1, x: 3203, y: 3205 };
        assert_eq!(h.markers, [want]);
        assert!(h.kept.is_empty());
        // Unequal region numbers: rx is east, ry is north.
        let h = read(&[("51_48_thl.json", r#"{"6":["0,3,5"]}"#)]);
        assert_eq!((h.markers[0].x, h.markers[0].y), (3267, 3077));
        assert_eq!((floor_name(0), floor_name(1), floor_name(3)), ("Ground".into(), "Floor 1".into(), "Floor 3".into()));
    }

    #[test]
    fn markers_sorted_by_file_then_line_order() {
        let b = r#"{"6":["0,9,9","0,1,1"]}"#;
        let h = read(&[("51_50_thl.json", r#"{"6":["0,2,2"]}"#), ("50_50_thl.json", b)]);
        assert_eq!(h.markers.iter().map(|m| m.key.as_str()).collect::<Vec<_>>(), ["50_50_thl.json|0,9,9", "50_50_thl.json|0,1,1", "51_50_thl.json|0,2,2"]);
    }

    #[test]
    fn bad_tile_line_counted() {
        let data = r#"{"6":["0,63,63","4,0,0","0,64,0","0,0,64","0,1","0,1,2,3","0,+1,2","0, 1,2","0,-1,2","","a,b,c",5],"1":["0,0,0"]}"#;
        let h = read(&[("50_50_thl.json", data)]);
        assert_eq!(h.markers.len(), 1);
        assert_eq!(h.kept, [kept("50_50_thl.json", KeptWhy::OtherLines { lines: 12, entries: 0 })]);
    }

    #[test]
    fn unparsable_known_file_kept_with_reason() {
        let deep = "[".repeat(100_000);
        for bad in ["", "not json", "{\"6\":[", "[1,2]", "7", "null", &deep] {
            for file in ["groups_hl.json", "50_50_thl.json"] {
                let h = read(&[(file, bad)]);
                assert!(h.tags.is_empty() && h.markers.is_empty());
                assert!(matches!(&h.kept[..], [Kept { file: f, why: KeptWhy::Unparsable(r) }] if f == file && !r.is_empty()), "{file}: {:?}", h.kept);
            }
        }
    }

    #[test]
    fn duplicate_keys_are_unparsable_never_dropped() {
        for dup in [r#"{"6":["0,1,1"],"6":["0,2,2"]}"#, r#"{"0":[],"6":["0,1,1"],"0":[]}"#, r#"{"6":[],"\u0036":[]}"#] {
            for file in ["groups_hl.json", "50_50_thl.json"] {
                let h = read(&[(file, dup)]);
                assert!(h.tags.is_empty() && h.markers.is_empty());
                assert_eq!(h.kept, [kept(file, KeptWhy::Unparsable("duplicate key".into()))], "{dup}");
            }
        }
        // Broken after the duplicate: the syntax error is the reason.
        let h = read(&[("50_50_thl.json", r#"{"6":[],"6":[]"#)]);
        assert!(matches!(&h.kept[..], [Kept { why: KeptWhy::Unparsable(r), .. }] if r != "duplicate key"), "{:?}", h.kept);
    }

    #[test]
    fn byte_order_mark_is_not_part_of_the_json() {
        let h = read(&[("50_50_thl.json", "\u{feff}{\"6\":[\"0,1,1\"]}")]);
        assert_eq!(h.markers.len(), 1);
        assert!(h.kept.is_empty());
    }

    #[test]
    fn option_slots_padded_to_ten_and_more_not_shown() {
        let over = "2|Banker|a|b|c|d|e|f|g|h|i|j|k";
        let h = read(&[("groups_hl.json", &groups(&["2|Banker", "2|Goblin (level-2)||Attack", over]))]);
        assert_eq!(h.tags.len(), 2);
        assert_eq!(h.tags[0].options, vec![""; 10]);
        assert_eq!(h.tags[0].line, "2|Banker");
        assert_eq!(h.tags[1].options, ["", "Attack", "", "", "", "", "", "", "", ""]);
        assert_eq!(h.kept, [kept("groups_hl.json", KeptWhy::OtherLines { lines: 1, entries: 0 })]);
    }

    #[test]
    fn unknown_file_listed() {
        let names = ["npc_hl.json", "50_50_lhl.json", "a.thl", "x_thl.json", "notes.json"];
        let files: Vec<(&str, &str)> = names.iter().map(|n| (*n, "{}")).collect();
        let h = read(&files);
        let mut want: Vec<Kept> = names.iter().map(|n| kept(n, KeptWhy::Unknown)).collect();
        want.sort_by(|a, b| a.file.cmp(&b.file));
        assert_eq!(h.kept, want);
        assert!(h.tags.is_empty() && h.markers.is_empty());
    }

    #[test]
    fn region_of_rejects_bak_and_garbage() {
        assert_eq!(region_of("50_50_thl.json"), Some((50, 50)));
        assert_eq!(region_of("0_255_thl.json"), Some((0, 255)));
        assert_eq!(region_of("0_0_thl.json"), Some((0, 0)));
        for bad in [
            "50_50_thl.json.bak", "50_50_thl.bak", "50_50_thl", "50_thl.json", "_50_thl.json", "50__thl.json", "50_50_50_thl.json", "+5_50_thl.json",
            "-5_50_thl.json", "-1_2_thl.json", "050_50_thl.json", "50_050_thl.json",
            "00_50_thl.json", "50_50_thl.JSON", "256_0_thl.json", "a_b_thl.json", "50_50_lhl.json", "groups_hl.json", "Highlights/50_50_thl.json", "",
        ] {
            assert_eq!(region_of(bad), None, "{bad}");
        }
    }

    #[test]
    fn oversized_file_too_large() {
        let pad = |len: usize| {
            let mut s = String::from(r#"{"6":["0,1,1"]}"#);
            s.push_str(&" ".repeat(len - s.len()));
            s
        };
        let h = read(&[("50_50_thl.json", &pad(1 << 20))]);
        assert_eq!(h.markers.len(), 1, "1 MiB is read");
        let h = read(&[("50_50_thl.json", &pad((1 << 20) + 1))]);
        assert!(h.markers.is_empty());
        assert_eq!(h.kept, [kept("50_50_thl.json", KeptWhy::TooLarge)]);
        let h = read(&[("notes.json", &pad((1 << 20) + 1))]);
        assert_eq!(h.kept, [kept("notes.json", KeptWhy::Unknown)], "a file not read is unknown at any size");
    }
}
