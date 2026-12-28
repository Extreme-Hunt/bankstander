//! The client's `Highlights/` folder, read for showing and edited by line: NPC tag-alls
//! (`groups_hl.json`) and tile markers (`<rx>_<ry>_thl.json`). Nothing here does I/O: what
//! carries the folder moves its bytes untouched, what this model doesn't understand is
//! listed as kept, and an edit changes only the lines it names.

use serde::de::{Deserializer, MapAccess, Visitor};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::ops::Range;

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
    /// lists at all (a key whose value is text, a number, an object or null). A "6" that
    /// is null is no lines: the game writes a region it has cleared as `{"6":null}`.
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
            if key == SLOT && value.is_null() {
                continue;
            }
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

/// An NPC's menu option slots, as a tag line holds them (padded to this many).
pub const TAG_SLOTS: usize = OPTIONS;

/// One line of one Highlights file: what an edit adds or removes.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LineEdit {
    /// The file's name, without the folder.
    pub file: String,
    /// The line as stored under "6".
    pub line: String,
}

/// Why edits weren't applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditRefused {
    /// An edit targets a file the app doesn't read (unknown, unparsable or too large), or
    /// one whose "6" isn't a list; `why` is what the view says of it.
    NotEditable { file: String, why: KeptWhy },
}

impl fmt::Display for EditRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EditRefused::NotEditable { file, why } => {
                let why = match why {
                    KeptWhy::Unknown => "this version doesn't read it".to_string(),
                    KeptWhy::Unparsable(why) => format!("it couldn't be read ({why})"),
                    KeptWhy::TooLarge => "it's over 1 MiB".to_string(),
                    KeptWhy::OtherLines { .. } => "its \"6\" isn't a list".to_string(),
                };
                write!(f, "{file} can't be edited: {why}")
            }
        }
    }
}

impl std::error::Error for EditRefused {}

/// An NPC's tag line as the game writes it, `2|<name>|<option slots>` padded to
/// [`TAG_SLOTS`]; None for an empty name, a `|` or control character in the name or an
/// option, or more than [`TAG_SLOTS`] options.
pub fn tag_line(name: &str, options: &[impl AsRef<str>]) -> Option<String> {
    let fits = |s: &str| !s.contains(|c: char| c == '|' || c.is_control());
    if name.is_empty() || !fits(name) || options.len() > TAG_SLOTS || !options.iter().all(|o| fits(o.as_ref())) {
        return None;
    }
    let mut line = format!("2|{name}");
    for slot in 0..TAG_SLOTS {
        line.push('|');
        line.push_str(options.get(slot).map_or("", |o| o.as_ref()));
    }
    Some(line)
}

/// `name` as shown: without the game's markup (`<col=ff9040>`, `</col>` and the like),
/// which some NPC names carry; `<br>` is a space, `<lt>` and `<gt>` are `<` and `>`. Text
/// with no `<` is returned as it is.
pub fn strip_markup(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut rest = name;
    while let Some(open) = rest.find('<') {
        out.push_str(&rest[..open]);
        match rest[open..].find('>') {
            Some(close) => {
                match &rest[open + 1..open + close] {
                    "br" => out.push(' '),
                    "lt" => out.push('<'),
                    "gt" => out.push('>'),
                    _ => {}
                }
                rest = &rest[open + close + 1..];
            }
            None => {
                // A lone "<" is text.
                out.push_str(&rest[open..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

/// Whether `t` is the tag of `name` with `options`, both compared padded to [`TAG_SLOTS`]
/// (a `TagAll` built by hand with fewer slots compares as padded too); false when either
/// has more than [`TAG_SLOTS`].
pub fn same_tag(t: &TagAll, name: &str, options: &[impl AsRef<str>]) -> bool {
    let slot = |slot: usize| (t.options.get(slot).map_or("", String::as_str), options.get(slot).map_or("", |o| o.as_ref()));
    t.name == name && t.options.len() <= TAG_SLOTS && options.len() <= TAG_SLOTS && (0..TAG_SLOTS).all(|n| slot(n).0 == slot(n).1)
}

/// The edit that marks world tile `(x, y)` on `plane`: its region's file and the line
/// within the region. None off the map (negative, past region 255, or plane over 3).
pub fn tile_edit(x: i32, y: i32, plane: u8) -> Option<LineEdit> {
    let region = |at: i32| u8::try_from(at.div_euclid(64)).ok().filter(|_| at >= 0);
    let (rx, ry) = (region(x)?, region(y)?);
    (plane <= 3).then(|| LineEdit { file: format!("{rx}_{ry}_thl.json"), line: format!("{plane},{},{}", x % 64, y % 64) })
}

/// What makes two lines of a file one entry: a tag's name and padded options, a tile's
/// floor and position, else the line itself.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Identity {
    Tag(String, Vec<String>),
    Tile(u8, i32, i32),
    Line(String),
}

fn identity(file: &str, region: Option<(u8, u8)>, line: &str) -> Identity {
    let known = match region {
        Some(region) => tile(file, region, line).map(|m| Identity::Tile(m.plane, m.x, m.y)),
        None => tag(line).map(|t| Identity::Tag(t.name, t.options)),
    };
    known.unwrap_or_else(|| Identity::Line(line.to_string()))
}

/// Applies line edits to the folder's files, each its name (without the folder) and bytes,
/// and returns the files that change, with their new bytes.
///
/// Removes come first: every copy of a removed line under "6" goes (compared as text, so
/// `2|Banker` and `2|Banker|||||||||` are different lines). Then each added line is
/// appended to "6" unless an entry of the same identity is there (a tag: the same name and
/// padded options; a tile: the same floor and position). Everything else stays as it was,
/// byte for byte: the other keys and their values, the key order, lines of other shapes
/// under "6", the layout around the lines kept and a byte order mark. Only the "6" list's
/// own inside is laid out anew where it is or becomes empty, and lines added to a list that
/// held none go straight between its brackets. A file not there that gets a line is made as
/// the game writes it, `{"6":[...]}`. A "6" that is null (no lines) becomes the list of the
/// lines added. A region file whose "6" is left with no line gets `"6":null`, as the game
/// writes a region it cleared (`{"6":null}`); `groups_hl.json` emptied keeps `"6":[]` (the
/// game deletes that file when it clears its last tag, which this doesn't do).
///
/// Refused when an edit targets a file [`editable`] refuses, or when the edited file would
/// be over 1 MiB (the view wouldn't read it).
pub fn apply_edits<'a>(
    files: impl IntoIterator<Item = (&'a str, &'a [u8])>,
    add: impl IntoIterator<Item = &'a LineEdit>,
    remove: impl IntoIterator<Item = &'a LineEdit>,
) -> Result<BTreeMap<String, Vec<u8>>, EditRefused> {
    let files: BTreeMap<&str, &[u8]> = files.into_iter().collect();
    let mut edits: BTreeMap<&str, (Vec<&str>, BTreeSet<&str>)> = BTreeMap::new();
    for e in add {
        edits.entry(&e.file).or_default().0.push(&e.line);
    }
    for e in remove {
        edits.entry(&e.file).or_default().1.insert(&e.line);
    }
    let mut out = BTreeMap::new();
    for (file, (add, remove)) in edits {
        if let Some(data) = edit_file(file, files.get(file).copied(), &add, &remove)? {
            out.insert(file.to_string(), data);
        }
    }
    Ok(out)
}

/// Whether lines can be edited in `file` as it is on disk (`data`): refused, with what the
/// view says of it, when the view keeps it as unknown, unparsable or too large, or when its
/// "6" is neither a list nor null (it can't take a line). Lines it can't show don't stop
/// edits.
pub fn editable(file: &str, data: &[u8]) -> Result<(), EditRefused> {
    let refused = |why| Err(EditRefused::NotEditable { file: file.to_string(), why });
    match Highlights::default().read_file(file, data) {
        Some(why @ (KeptWhy::Unknown | KeptWhy::Unparsable(_) | KeptWhy::TooLarge)) => refused(why),
        Some(why) if object(data).is_ok_and(|keys| keys.get(SLOT).is_some_and(|v| !v.is_array() && !v.is_null())) => refused(why),
        _ => Ok(()),
    }
}

/// `file`'s new bytes after the edits, None when they change nothing.
fn edit_file(file: &str, data: Option<&[u8]>, add: &[&str], remove: &BTreeSet<&str>) -> Result<Option<Vec<u8>>, EditRefused> {
    let refused = |why| EditRefused::NotEditable { file: file.to_string(), why };
    let region = region_of(file);
    if region.is_none() && file != GROUPS {
        return Err(refused(KeptWhy::Unknown));
    }
    let Some(data) = data else {
        let mut seen = BTreeSet::new();
        let lines: Vec<&str> = add.iter().copied().filter(|l| seen.insert(identity(file, region, l))).collect();
        if lines.is_empty() {
            return Ok(None);
        }
        let out = format!(r#"{{"6":{}}}"#, json_text(&lines)).into_bytes();
        if out.len() > MAX_FILE {
            return Err(refused(KeptWhy::TooLarge));
        }
        return Ok(Some(out));
    };
    editable(file, data)?;
    let bom = if data.starts_with(b"\xef\xbb\xbf") { 3 } else { 0 };
    // `object` accepted it: valid UTF-8 JSON.
    let text = std::str::from_utf8(&data[bom..]).map_err(|e| refused(KeptWhy::Unparsable(e.to_string())))?;
    let scanned = || refused(KeptWhy::Unparsable("not read as it was parsed".to_string()));
    let (members, close) = members(text).ok_or_else(scanned)?;
    let six = members.iter().find(|(key, _)| key == SLOT).map(|(_, span)| span.clone());
    // `editable` let "6" through: a list, or null (no lines).
    let null = six.as_ref().is_some_and(|span| &text[span.clone()] == "null");
    let items = match &six {
        Some(span) if !null => array_items(text, span.clone()).ok_or_else(scanned)?,
        _ => Vec::new(),
    };
    // The lines kept, and the identities they hold.
    let mut seen = BTreeSet::new();
    let mut kept = Vec::new();
    for (n, span) in items.iter().enumerate() {
        let line = serde_json::from_str::<Value>(&text[span.clone()]).map_err(|_| scanned())?;
        let line = line.as_str();
        if line.is_some_and(|l| remove.contains(l)) {
            continue;
        }
        if let Some(line) = line {
            seen.insert(identity(file, region, line));
        }
        kept.push(n);
    }
    let added: Vec<&str> = add.iter().copied().filter(|l| seen.insert(identity(file, region, l))).collect();
    if kept.len() == items.len() && added.is_empty() {
        return Ok(None);
    }
    let (at, new) = match six {
        // A region left with no line is written as the game writes one it cleared.
        Some(span) if region.is_some() && kept.is_empty() && added.is_empty() => (span, "null".to_string()),
        Some(span) if null => (span, json_text(&added)),
        Some(span) => (span.start + 1..span.end - 1, array_inner(text, span, &items, &kept, &added)),
        // Only adds get here: a remove from a list that isn't there changed nothing.
        None => match members.last() {
            Some((_, last)) => (last.end..last.end, format!(r#","6":{}"#, json_text(&added))),
            None => (close..close, format!(r#""6":{}"#, json_text(&added))),
        },
    };
    let body = &data[bom..];
    let out = [&data[..bom], &body[..at.start], new.as_bytes(), &body[at.end..]].concat();
    if out.len() > MAX_FILE {
        return Err(refused(KeptWhy::TooLarge));
    }
    Ok(Some(out))
}

/// Lines as a compact JSON list.
fn json_text(lines: &[&str]) -> String {
    serde_json::to_string(lines).expect("strings serialise")
}

/// The new text between the brackets of the list at `span` with `items`: the `kept` ones
/// (by index) with the layout around them, then `added` laid out as the last line was.
fn array_inner(text: &str, span: Range<usize>, items: &[Range<usize>], kept: &[usize], added: &[&str]) -> String {
    let inner = span.start + 1..span.end - 1;
    let line = |l: &&str| serde_json::to_string(l).expect("strings serialise");
    let Some((first, last)) = items.first().zip(items.last()) else {
        return added.iter().map(line).collect::<Vec<_>>().join(",");
    };
    if kept.is_empty() && added.is_empty() {
        return String::new();
    }
    let lead = &text[inner.start..first.start];
    let trail = &text[last.end..inner.end];
    // What went before the last line, so a new one follows the same layout.
    let gap = match items.len() {
        1 => format!(",{lead}"),
        n => text[items[n - 2].end..last.start].to_string(),
    };
    let mut out = lead.to_string();
    for (n, &k) in kept.iter().enumerate() {
        if n > 0 {
            out.push_str(&text[items[k - 1].end..items[k].start]);
        }
        out.push_str(&text[items[k].clone()]);
    }
    for (n, l) in added.iter().enumerate() {
        if n > 0 || !kept.is_empty() {
            out.push_str(&gap);
        }
        out.push_str(&line(l));
    }
    out.push_str(trail);
    out
}

// Spans in JSON text `object` has accepted (so well formed, nested at most 128 deep);
// None for anything else.

fn skip_space(b: &[u8], mut i: usize) -> usize {
    while b.get(i).is_some_and(|c| matches!(c, b' ' | b'\t' | b'\n' | b'\r')) {
        i += 1;
    }
    i
}

/// The end of the string starting at `i`.
fn skip_string(b: &[u8], i: usize) -> Option<usize> {
    let mut j = i + 1;
    loop {
        match b.get(j)? {
            b'\\' => j += 2,
            b'"' => return Some(j + 1),
            _ => j += 1,
        }
    }
}

/// The end of the value starting at `i`.
fn skip_value(b: &[u8], i: usize) -> Option<usize> {
    match b.get(i)? {
        b'"' => skip_string(b, i),
        b'{' | b'[' => {
            let (mut depth, mut j) = (0usize, i);
            loop {
                match b.get(j)? {
                    b'"' => {
                        j = skip_string(b, j)?;
                        continue;
                    }
                    b'{' | b'[' => depth += 1,
                    b'}' | b']' => {
                        depth -= 1;
                        if depth == 0 {
                            return Some(j + 1);
                        }
                    }
                    _ => {}
                }
                j += 1;
            }
        }
        _ => {
            let mut j = i;
            while b.get(j).is_some_and(|c| !matches!(c, b',' | b']' | b'}' | b' ' | b'\t' | b'\n' | b'\r')) {
                j += 1;
            }
            (j > i).then_some(j)
        }
    }
}

/// An object's members, each its key and its value's span.
type Members = Vec<(String, Range<usize>)>;

/// The top-level object's members and where its closing brace is.
fn members(text: &str) -> Option<(Members, usize)> {
    let b = text.as_bytes();
    let mut i = skip_space(b, 0);
    (b.get(i) == Some(&b'{')).then_some(())?;
    i = skip_space(b, i + 1);
    let mut out = Vec::new();
    if b.get(i) == Some(&b'}') {
        return Some((out, i));
    }
    loop {
        let end = skip_string(b, i)?;
        let key: String = serde_json::from_str(text.get(i..end)?).ok()?;
        i = skip_space(b, end);
        (b.get(i) == Some(&b':')).then_some(())?;
        let start = skip_space(b, i + 1);
        let end = skip_value(b, start)?;
        out.push((key, start..end));
        i = skip_space(b, end);
        match b.get(i)? {
            b',' => i = skip_space(b, i + 1),
            b'}' => return Some((out, i)),
            _ => return None,
        }
    }
}

/// The spans of the items of the list at `span`.
fn array_items(text: &str, span: Range<usize>) -> Option<Vec<Range<usize>>> {
    let b = text.as_bytes();
    (b.get(span.start) == Some(&b'[')).then_some(())?;
    let mut i = skip_space(b, span.start + 1);
    let mut out = Vec::new();
    if b.get(i) == Some(&b']') {
        return Some(out);
    }
    loop {
        let end = skip_value(b, i)?;
        out.push(i..end);
        i = skip_space(b, end);
        match b.get(i)? {
            b',' => i = skip_space(b, i + 1),
            b']' => return (i + 1 == span.end).then_some(out),
            _ => return None,
        }
    }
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
    fn markup_stripped_for_showing() {
        assert_eq!(strip_markup("Testman"), "Testman");
        assert_eq!(strip_markup("<col=ff9040>Testman</col>"), "Testman");
        assert_eq!(strip_markup("Test <col=00ffff>guard</col> (level-3)"), "Test guard (level-3)");
        assert_eq!(strip_markup("Odd < name"), "Odd < name", "a lone < is text");
        assert_eq!(strip_markup("Test<br>man"), "Test man", "a line break is a space");
        assert_eq!(strip_markup("<lt>Testman<gt>"), "<Testman>", "the escapes are their characters");
    }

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
        for odd in [r#"{"6":"text"}"#, r#"{"6":{"a":[]}}"#, r#"{"6":7}"#, r#"{"0":null}"#] {
            assert_eq!(read(&[("groups_hl.json", odd)]).kept, [kept("groups_hl.json", KeptWhy::OtherLines { lines: 0, entries: 1 })], "{odd}");
        }
        for empty in ["{}", r#"{"6":[]}"#, r#"{"0":[]}"#, r#"{"6":null}"#] {
            assert_eq!(read(&[("groups_hl.json", empty)]), Highlights::default(), "{empty}");
        }
    }

    #[test]
    fn cleared_region_is_no_markers() {
        // The game rewrites each region file it clears as exactly this.
        let h = read(&[("50_50_thl.json", r#"{"6":null}"#), ("51_50_thl.json", "{ \"6\" : null }"), ("52_50_thl.json", r#"{"6":["0,1,1"]}"#)]);
        assert!(h.kept.is_empty(), "nothing not shown: {:?}", h.kept);
        assert_eq!(h.markers.iter().map(|m| m.key.as_str()).collect::<Vec<_>>(), ["52_50_thl.json|0,1,1"]);
        assert_eq!(editable("50_50_thl.json", br#"{"6":null}"#), Ok(()));
        assert_eq!(editable("groups_hl.json", br#"{"6":null}"#), Ok(()));
        // Left as it is when nothing changes in it.
        assert_eq!(apply(&[("50_50_thl.json", r#"{"6":null}"#)], &[], &[edit("50_50_thl.json", "0,1,1")]).unwrap(), BTreeMap::new());
        // A line added to it makes the list.
        let got = apply(&[("50_50_thl.json", r#"{"6":null}"#)], &[edit("50_50_thl.json", "0,1,1"), edit("50_50_thl.json", "0,2,2")], &[]).unwrap();
        assert_eq!(got, one("50_50_thl.json", r#"{"6":["0,1,1","0,2,2"]}"#));
        let got = apply(&[("50_50_thl.json", "\u{feff}{ \"0\":1, \"6\" : null }")], &[edit("50_50_thl.json", "0,1,1")], &[]).unwrap();
        assert_eq!(got, one("50_50_thl.json", "\u{feff}{ \"0\":1, \"6\" : [\"0,1,1\"] }"));
        let got = apply(&[("groups_hl.json", r#"{"6":null}"#)], &[edit(GROUPS, BANKER)], &[]).unwrap();
        assert_eq!(got, one(GROUPS, &format!(r#"{{"6":["{BANKER}"]}}"#)));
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

    fn edit(file: &str, line: &str) -> LineEdit {
        LineEdit { file: file.into(), line: line.into() }
    }

    /// `apply_edits` over `files`, the changed files as text.
    fn apply(files: &[(&str, &str)], add: &[LineEdit], remove: &[LineEdit]) -> Result<BTreeMap<String, String>, EditRefused> {
        let out = apply_edits(files.iter().map(|(n, d)| (*n, d.as_bytes())), add, remove)?;
        Ok(out.into_iter().map(|(n, d)| (n, String::from_utf8(d).unwrap())).collect())
    }

    fn one(file: &str, data: &str) -> BTreeMap<String, String> {
        BTreeMap::from([(file.to_string(), data.to_string())])
    }

    const GOBLIN: &str = "2|Testgoblin (level-2)||Attack||||||||";

    #[test]
    fn apply_keeps_other_keys_entries_and_order() {
        let guard = tag_line("Testguard", &["Talk-to"]).unwrap();
        // Keys out of sorted order, odd lines under "6", values of every kind elsewhere.
        let data = format!(r#"{{"0":["2|Banker|x"],"6":["{GOBLIN}","odd",5,{{"a":[1]}},"2|Banker"],"3":{{"b":[null,true,1.50]}},"1":"t"}}"#);
        let got = apply(&[("groups_hl.json", &data)], &[edit(GROUPS, &guard)], &[edit(GROUPS, GOBLIN)]).unwrap();
        let want = format!(r#"{{"0":["2|Banker|x"],"6":["odd",5,{{"a":[1]}},"2|Banker","{guard}"],"3":{{"b":[null,true,1.50]}},"1":"t"}}"#);
        assert_eq!(got, one(GROUPS, &want));
        // Laid out over lines: the layout of everything kept stays, the new line follows the last's.
        let data = "{\n  \"6\": [\n    \"0,1,1\",\n    \"0,2,2\",\n    \"0,3,3\"\n  ],\n  \"0\" : [ \"x\" ]\n}\n";
        let got = apply(&[("50_50_thl.json", data)], &[edit("50_50_thl.json", "0,4,4")], &[edit("50_50_thl.json", "0,1,1")]).unwrap();
        assert_eq!(got, one("50_50_thl.json", "{\n  \"6\": [\n    \"0,2,2\",\n    \"0,3,3\",\n    \"0,4,4\"\n  ],\n  \"0\" : [ \"x\" ]\n}\n"));
        let got = apply(&[("50_50_thl.json", data)], &[], &[edit("50_50_thl.json", "0,3,3")]).unwrap();
        assert_eq!(got, one("50_50_thl.json", "{\n  \"6\": [\n    \"0,1,1\",\n    \"0,2,2\"\n  ],\n  \"0\" : [ \"x\" ]\n}\n"));
        let one_line = "{\n  \"6\": [\n    \"0,1,1\"\n  ]\n}";
        let got = apply(&[("50_50_thl.json", one_line)], &[edit("50_50_thl.json", "0,2,2")], &[]).unwrap();
        assert_eq!(got, one("50_50_thl.json", "{\n  \"6\": [\n    \"0,1,1\",\n    \"0,2,2\"\n  ]\n}"));
        // No "6" yet: added after the other keys.
        let got = apply(&[("groups_hl.json", r#"{"0":[]}"#)], &[edit(GROUPS, GOBLIN)], &[]).unwrap();
        assert_eq!(got, one(GROUPS, &format!(r#"{{"0":[],"6":["{GOBLIN}"]}}"#)));
        let got = apply(&[("groups_hl.json", "{ }")], &[edit(GROUPS, GOBLIN)], &[]).unwrap();
        assert_eq!(got, one(GROUPS, &format!(r#"{{ "6":["{GOBLIN}"]}}"#)));
        // Only the files that change; files not named are never returned.
        let files = [("groups_hl.json", data), ("50_50_thl.json", one_line), ("notes.json", "x")];
        let got = apply(&files, &[edit("50_50_thl.json", "0,2,2")], &[]).unwrap();
        assert_eq!(got.keys().collect::<Vec<_>>(), ["50_50_thl.json"]);
    }

    #[test]
    fn apply_removes_every_copy_of_the_line() {
        // The same line twice, once written with an escape; the unpadded Banker is another line.
        let data = format!(r#"{{"6":["{BANKER}","2|Banker","{GOBLIN}","2\u007cBanker|Talk-to||Bank|Collect||||||"]}}"#);
        let got = apply(&[("groups_hl.json", &data)], &[], &[edit(GROUPS, BANKER)]).unwrap();
        assert_eq!(got, one(GROUPS, &format!(r#"{{"6":["2|Banker","{GOBLIN}"]}}"#)));
        let got = apply(&[("50_50_thl.json", r#"{"6":["0,1,1","0,2,2","0,1,1"],"0":["0,1,1"]}"#)], &[], &[edit("50_50_thl.json", "0,1,1")]).unwrap();
        assert_eq!(got, one("50_50_thl.json", r#"{"6":["0,2,2"],"0":["0,1,1"]}"#), "only under \"6\"");
        // A line not there changes nothing.
        assert_eq!(apply(&[("groups_hl.json", &data)], &[], &[edit(GROUPS, "2|Testnobody")]).unwrap(), BTreeMap::new());
        assert_eq!(apply(&[], &[], &[edit("50_50_thl.json", "0,1,1")]).unwrap(), BTreeMap::new(), "nor in a file not there");
    }

    #[test]
    fn apply_adds_once_by_identity() {
        let padded = tag_line("Banker", &[] as &[&str]).unwrap();
        assert_eq!(padded, BARE_BANKER);
        let files = [("groups_hl.json", r#"{"6":["2|Banker"]}"#), ("50_50_thl.json", r#"{"6":["0,01,2"]}"#)];
        // Padded and unpadded are one tag; leading zeros are one tile.
        assert_eq!(apply(&files, &[edit(GROUPS, &padded), edit("50_50_thl.json", "0,1,2")], &[]).unwrap(), BTreeMap::new());
        // The same add twice is one line.
        let got = apply(&files, &[edit(GROUPS, GOBLIN), edit(GROUPS, GOBLIN), edit(GROUPS, "2|Testgoblin (level-2)||Attack")], &[]).unwrap();
        assert_eq!(got, one(GROUPS, &format!(r#"{{"6":["2|Banker","{GOBLIN}"]}}"#)));
        // Another floor, or another kind than 2, is another entry.
        let got = apply(&files, &[edit("50_50_thl.json", "1,1,2")], &[]).unwrap();
        assert_eq!(got, one("50_50_thl.json", r#"{"6":["0,01,2","1,1,2"]}"#));
        let got = apply(&[("groups_hl.json", r#"{"6":["1|Banker||||||||||"]}"#)], &[edit(GROUPS, BARE_BANKER)], &[]).unwrap();
        assert_eq!(got, one(GROUPS, &format!(r#"{{"6":["1|Banker||||||||||","{BARE_BANKER}"]}}"#)));
        // Removed and added back: removes come first, so the line stays, written once at the end.
        let got = apply(&files, &[edit(GROUPS, BARE_BANKER)], &[edit(GROUPS, "2|Banker")]).unwrap();
        assert_eq!(got, one(GROUPS, &format!(r#"{{"6":["{BARE_BANKER}"]}}"#)));
    }

    #[test]
    fn two_bankers_stay_two() {
        let files = [("groups_hl.json", r#"{"6":["2|Banker|Talk-to||Bank|Collect"]}"#)];
        let got = apply(&files, &[edit(GROUPS, BARE_BANKER)], &[]).unwrap();
        let h = read(&[(GROUPS, &got[GROUPS])]);
        assert_eq!(h.tags.iter().map(|t| t.line.as_str()).collect::<Vec<_>>(), ["2|Banker|Talk-to||Bank|Collect", BARE_BANKER]);
        assert!(same_tag(&h.tags[0], "Banker", &["Talk-to", "", "Bank", "Collect"]));
        assert!(same_tag(&h.tags[0], "Banker", &["Talk-to", "", "Bank", "Collect", "", "", "", "", "", ""]));
        assert!(!same_tag(&h.tags[0], "Banker", &[] as &[&str]));
        assert!(same_tag(&h.tags[1], "Banker", &[] as &[&str]));
        assert!(!same_tag(&h.tags[1], "banker", &[] as &[&str]));
        assert!(!same_tag(&h.tags[1], "Banker", &[""; 11]), "more than ten slots is no tag");
        let short = TagAll { key: String::new(), line: String::new(), name: "Banker".into(), options: vec!["Talk-to".into()] };
        assert!(same_tag(&short, "Banker", &["Talk-to", ""]), "a hand-made tag compares padded");
        assert!(!same_tag(&short, "Banker", &[] as &[&str]));
    }

    #[test]
    fn new_region_file_in_game_shape() {
        let e = tile_edit(3203, 3205, 1).unwrap();
        let got = apply(&[("groups_hl.json", "{}")], &[e.clone(), tile_edit(3204, 3205, 1).unwrap()], &[]).unwrap();
        assert_eq!(got, one("50_50_thl.json", r#"{"6":["1,3,5","1,4,5"]}"#));
        let got = apply(&[], &[edit(GROUPS, GOBLIN)], &[]).unwrap();
        assert_eq!(got, one(GROUPS, &format!(r#"{{"6":["{GOBLIN}"]}}"#)));
        // Added and removed in one go: nothing to write.
        assert_eq!(apply(&[], &[], &[e]).unwrap(), BTreeMap::new());
    }

    #[test]
    fn emptied_file_keeps_slot_key() {
        // A region emptied is written as the game writes one it cleared.
        let got = apply(&[("50_50_thl.json", r#"{"6":["0,1,1"]}"#)], &[], &[edit("50_50_thl.json", "0,1,1")]).unwrap();
        assert_eq!(got, one("50_50_thl.json", r#"{"6":null}"#));
        let got = apply(&[("50_50_thl.json", "{\n  \"6\": [\n    \"0,1,1\",\n    \"0,1,1\"\n  ]\n}")], &[], &[edit("50_50_thl.json", "0,1,1")]).unwrap();
        assert_eq!(got, one("50_50_thl.json", "{\n  \"6\": null\n}"));
        let got = apply(&[("50_50_thl.json", r#"{"6":["0,1,1"],"0":["0,2,2"]}"#)], &[], &[edit("50_50_thl.json", "0,1,1")]).unwrap();
        assert_eq!(got, one("50_50_thl.json", r#"{"6":null,"0":["0,2,2"]}"#));
        assert_eq!(read(&[("50_50_thl.json", r#"{"6":null}"#)]), Highlights::default(), "read back as no markers");
        // A line of another shape under "6" stays, so the list does.
        let got = apply(&[("50_50_thl.json", r#"{"6":["0,1,1",5]}"#)], &[], &[edit("50_50_thl.json", "0,1,1")]).unwrap();
        assert_eq!(got, one("50_50_thl.json", r#"{"6":[5]}"#));
        // NPC tags emptied keep the list.
        let got = apply(&[("groups_hl.json", r#"{"0":[1],"6":["2|Banker"]}"#)], &[], &[edit(GROUPS, "2|Banker")]).unwrap();
        assert_eq!(got, one(GROUPS, r#"{"0":[1],"6":[]}"#));
    }

    #[test]
    fn unparsable_large_unknown_refused() {
        let refused = |file: &str, why: KeptWhy| Err(EditRefused::NotEditable { file: file.into(), why });
        let big = format!(r#"{{"6":["0,1,1"]}}{}"#, " ".repeat(1 << 20));
        let cases = [
            ("npc_hl.json", r#"{"6":[]}"#),
            ("groups_hl.json", r#"{"6":["#),
            ("50_50_thl.json", r#"{"6":[],"6":[]}"#),
            ("50_50_thl.json", "[]"),
            ("50_50_thl.json", &big),
        ];
        let whys: Vec<KeptWhy> = cases.iter().map(|&(file, data)| read(&[(file, data)]).kept[0].why.clone()).collect();
        assert!(matches!(&whys[..], [KeptWhy::Unknown, KeptWhy::Unparsable(_), KeptWhy::Unparsable(d), KeptWhy::Unparsable(_), KeptWhy::TooLarge] if d == "duplicate key"), "{whys:?}");
        for ((file, data), why) in cases.into_iter().zip(whys) {
            // Any edit into it, an add or a remove even of a line it doesn't hold, is refused for the reason the view gives.
            assert_eq!(apply(&[(file, data)], &[edit(file, "0,2,2")], &[]), refused(file, why.clone()), "{file} {why:?}");
            assert_eq!(apply(&[(file, data)], &[], &[edit(file, "0,9,9")]), refused(file, why.clone()), "{file} {why:?}");
            // Untouched, it doesn't stop edits elsewhere.
            assert!(apply(&[(file, data)], &[edit("51_50_thl.json", "0,2,2")], &[]).is_ok());
        }
        // A name the app doesn't read is never created either.
        assert_eq!(apply(&[], &[edit("notes.json", "x")], &[]), refused("notes.json", KeptWhy::Unknown));
        // "6" that isn't a list can't take a line.
        let why = KeptWhy::OtherLines { lines: 0, entries: 1 };
        assert_eq!(apply(&[(GROUPS, r#"{"6":"text"}"#)], &[edit(GROUPS, GOBLIN)], &[]), refused(GROUPS, why));
        // Lines the app can't show don't stop edits: they're kept where they are.
        let data = r#"{"6":["9,9","0,1,1",7,"0,2,2"],"0":["0,3,3"]}"#;
        let got = apply(&[("50_50_thl.json", data)], &[edit("50_50_thl.json", "0,4,4")], &[edit("50_50_thl.json", "0,1,1")]).unwrap();
        assert_eq!(got, one("50_50_thl.json", r#"{"6":["9,9",7,"0,2,2","0,4,4"],"0":["0,3,3"]}"#));
    }

    #[test]
    fn edit_past_one_mib_refused() {
        let line = "0,1,1";
        let fill = (1 << 20) - r#"{"6":["0,1,1"]}"#.len();
        let data = format!(r#"{{"6":["{line}"]}}{}"#, " ".repeat(fill));
        assert_eq!(data.len(), 1 << 20);
        assert!(editable("50_50_thl.json", data.as_bytes()).is_ok());
        let got = apply(&[("50_50_thl.json", &data)], &[edit("50_50_thl.json", "0,2,2")], &[]);
        assert_eq!(got, Err(EditRefused::NotEditable { file: "50_50_thl.json".into(), why: KeptWhy::TooLarge }));
        // Shrinking it is fine.
        assert!(apply(&[("50_50_thl.json", &data)], &[], &[edit("50_50_thl.json", line)]).is_ok());
        // A file made anew past 1 MiB is refused too.
        let lines: Vec<String> = (0..2000).map(|n| format!("2|Zz {n} {}|Talk-to|||||||||", "x".repeat(600))).collect();
        let adds: Vec<LineEdit> = lines.iter().map(|l| edit(GROUPS, l)).collect();
        let got = apply_edits(std::iter::empty(), &adds, &[]).map(|f| f.values().map(Vec::len).collect::<Vec<_>>());
        assert_eq!(got, Err(EditRefused::NotEditable { file: GROUPS.into(), why: KeptWhy::TooLarge }));
        assert!(apply_edits(std::iter::empty(), &adds[..10], &[]).is_ok(), "a small one is made");
    }

    #[test]
    fn editable_per_file() {
        let not_list = KeptWhy::OtherLines { lines: 0, entries: 1 };
        let refused = |file: &str, why: KeptWhy| Err(EditRefused::NotEditable { file: file.into(), why });
        assert_eq!(editable(GROUPS, br#"{"6":"text"}"#), refused(GROUPS, not_list.clone()));
        assert_eq!(editable(GROUPS, br#"{"0":[],"\u0036":7}"#), refused(GROUPS, not_list));
        assert_eq!(editable("notes.json", b"{}"), refused("notes.json", KeptWhy::Unknown));
        assert!(matches!(editable(GROUPS, b"{"), Err(EditRefused::NotEditable { why: KeptWhy::Unparsable(_), .. })));
        assert_eq!(editable("50_50_thl.json", &[b' '; (1 << 20) + 1]), refused("50_50_thl.json", KeptWhy::TooLarge));
        for ok in [r#"{"6":[],"0":"text"}"#, r#"{"3":{"a":1},"6":["x",1]}"#, r#"{"0":5}"#, "{}", "\u{feff}{}"] {
            assert_eq!(editable(GROUPS, ok.as_bytes()), Ok(()), "{ok}");
            assert_eq!(editable("50_50_thl.json", ok.as_bytes()), Ok(()), "{ok}");
        }
    }

    #[test]
    fn bom_kept() {
        let data = "\u{feff}{\"6\":[\"0,1,1\"]}";
        let got = apply(&[("50_50_thl.json", data)], &[edit("50_50_thl.json", "0,2,2")], &[]).unwrap();
        assert_eq!(got, one("50_50_thl.json", "\u{feff}{\"6\":[\"0,1,1\",\"0,2,2\"]}"));
        let got = apply(&[("50_50_thl.json", data)], &[], &[edit("50_50_thl.json", "0,1,1")]).unwrap();
        assert_eq!(got, one("50_50_thl.json", "\u{feff}{\"6\":null}"));
    }

    #[test]
    fn apply_then_from_files_shows_edit() {
        let mut files: BTreeMap<String, String> = BTreeMap::from([
            (GROUPS.to_string(), format!(r#"{{"6":["{BANKER}","{GOBLIN}"],"0":["x"]}}"#)),
            ("50_50_thl.json".to_string(), r#"{"6":["1,3,5","0,0,0"]}"#.to_string()),
        ]);
        let tag = tag_line("Testgoblin (level-5)", &["", "Attack"]).unwrap();
        let add = [edit(GROUPS, &tag), tile_edit(3264, 3200, 0).unwrap(), tile_edit(3203, 3206, 1).unwrap()];
        let remove = [edit(GROUPS, BANKER), edit("50_50_thl.json", "1,3,5")];
        let list: Vec<(&str, &str)> = files.iter().map(|(n, d)| (n.as_str(), d.as_str())).collect();
        let changed = apply(&list, &add, &remove).unwrap();
        assert_eq!(changed.keys().collect::<Vec<_>>(), ["50_50_thl.json", "51_50_thl.json", GROUPS]);
        files.extend(changed);
        let list: Vec<(&str, &str)> = files.iter().map(|(n, d)| (n.as_str(), d.as_str())).collect();
        let h = read(&list);
        assert_eq!(h.tags.iter().map(|t| t.line.as_str()).collect::<Vec<_>>(), [GOBLIN, tag.as_str()]);
        assert!(same_tag(&h.tags[1], "Testgoblin (level-5)", &["", "Attack"]));
        let at: Vec<_> = h.markers.iter().map(|m| (m.plane, m.x, m.y)).collect();
        assert_eq!(at, [(0, 3200, 3200), (1, 3203, 3206), (0, 3264, 3200)]);
        assert_eq!(h.kept, [kept(GROUPS, KeptWhy::OtherLines { lines: 1, entries: 0 })]);
    }

    #[test]
    fn tile_edit_region_and_line() {
        assert_eq!(tile_edit(3203, 3205, 1), Some(edit("50_50_thl.json", "1,3,5")));
        assert_eq!(tile_edit(0, 0, 0), Some(edit("0_0_thl.json", "0,0,0")));
        assert_eq!(tile_edit(16383, 63, 3), Some(edit("255_0_thl.json", "3,63,63")));
        assert_eq!(tile_edit(3267, 3077, 2), Some(edit("51_48_thl.json", "2,3,5")));
        for (x, y, plane) in [(-1, 0, 0), (0, -1, 0), (16384, 0, 0), (0, 16384, 0), (0, 0, 4), (i32::MIN, 0, 0), (i32::MAX, 0, 0)] {
            assert_eq!(tile_edit(x, y, plane), None, "{x}, {y}, {plane}");
        }
        // What it makes reads back as the same tile.
        let e = tile_edit(3267, 3077, 2).unwrap();
        let h = read(&[(&e.file, &format!(r#"{{"6":["{}"]}}"#, e.line))]);
        assert_eq!((h.markers[0].plane, h.markers[0].x, h.markers[0].y), (2, 3267, 3077));
    }

    #[test]
    fn tag_line_pads_to_ten_refuses_bar() {
        assert_eq!(TAG_SLOTS, 10);
        assert_eq!(tag_line("Banker", &["Talk-to", "", "Bank", "Collect"]).as_deref(), Some(BANKER));
        assert_eq!(tag_line("Banker", &[""; 10]).as_deref(), Some(BARE_BANKER));
        assert_eq!(tag_line("Testgoblin (level-2)", &["", "Attack"]).as_deref(), Some(GOBLIN));
        let full = ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j"];
        assert_eq!(tag_line("Banker", &full).as_deref(), Some("2|Banker|a|b|c|d|e|f|g|h|i|j"));
        assert_eq!(tag_line("Banker", &["a"; 11]), None, "more than ten slots");
        assert_eq!(tag_line("", &["Talk-to"]), None, "no name");
        for bad in ["Bank|er", "Bank\ner", "Bank\u{0}er", "Bank\ter", "Bank\u{7f}er", "Bank\u{85}er"] {
            assert_eq!(tag_line(bad, &["Talk-to"]), None, "{bad:?}");
            assert_eq!(tag_line("Banker", &[bad]), None, "{bad:?} as an option");
        }
        // What it makes reads back as the same tag.
        let line = tag_line("Testgoblin (level-2)", &["", "Attack"]).unwrap();
        let t = tag(&line).unwrap();
        assert!(same_tag(&t, "Testgoblin (level-2)", &["", "Attack"]));
        assert_eq!(tag_line(&t.name, &t.options).as_deref(), Some(line.as_str()));
    }
}
