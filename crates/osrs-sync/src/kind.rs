//! What the code that carries files (backup, copy, push/pull, restore, status, retention)
//! carries: a [`Kind`] is one game file or a folder of them, its files named by
//! [`RelName`] and held as a [`FileSet`]. `FileKind`, and what is keyed by it in the
//! session, drafts, versions and damage checks, stays as it is.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use crate::fs::{Entry, EntryKind, FileInfo, Fs};
use crate::layout::FileKind;

/// A kind of game data the app carries for an account.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    /// One of the three game files.
    File(FileKind),
    /// The game's `Highlights/` folder: its NPC tags (`groups_hl.json`) and tile markers
    /// (`<rx>_<ry>_thl.json`), and the files beside them it may write (see
    /// [`highlight_file`]). The last of [`Kind::ALL`]: carried as a whole folder, mirrored
    /// by pulls, pushes, Copy and exact restores.
    Highlights,
}

/// Where a kind's files are in an account folder (or a backup set, or a copy folder).
#[derive(Debug, Clone, Copy)]
pub enum Shape {
    /// One file of this name.
    One(&'static str),
    /// The files in folder `dir` (one level, no subfolders) whose names `accepts`.
    Folder { dir: &'static str, accepts: fn(&str) -> bool },
}

impl Shape {
    /// Whether `rel` is one of this shape's files.
    pub fn owns(&self, rel: &RelName) -> bool {
        match (self, rel.0.split_once('/')) {
            (Shape::One(name), None) => rel.0 == *name,
            (Shape::Folder { dir, accepts }, Some((d, name))) => d == *dir && accepts(name),
            _ => false,
        }
    }
}

impl Kind {
    /// Every kind, in [`Kind::order`].
    pub const ALL: &'static [Kind] = &[Kind::File(FileKind::EntrySwaps), Kind::File(FileKind::EntrySwapsAlt), Kind::File(FileKind::Preferences2), Kind::Highlights];

    pub fn shape(&self) -> Shape {
        match self {
            Kind::File(k) => Shape::One(k.file_name()),
            Kind::Highlights => Shape::Folder { dir: HIGHLIGHTS, accepts: highlight_file },
        }
    }

    /// The game file it is, when it is one.
    pub fn single(&self) -> Option<FileKind> {
        match self {
            Kind::File(k) => Some(*k),
            Kind::Highlights => None,
        }
    }

    /// How a line for people names it: its file's name, or its folder's with a '/'.
    pub fn shown(&self) -> &'static str {
        match self {
            Kind::File(k) => k.file_name(),
            Kind::Highlights => "Highlights/",
        }
    }

    /// Whether having its file makes a folder an account's (`accounts::discover`): one
    /// file only; a folder alone never does.
    pub fn finds_account(&self) -> bool {
        matches!(self.shape(), Shape::One(_))
    }

    /// The kind whose file `rel` is, if any.
    pub fn owning(rel: &RelName) -> Option<Kind> {
        Kind::ALL.iter().copied().find(|k| k.shape().owns(rel))
    }

    /// Its place in [`Kind::ALL`]: how kinds are listed and written.
    pub fn order(&self) -> usize {
        Kind::ALL.iter().position(|k| k == self).unwrap_or(Kind::ALL.len())
    }
}

/// The Highlights folder's name in an account folder.
const HIGHLIGHTS: &str = "Highlights";

/// Whether `name`, a file in the Highlights folder, is one the kind carries: the game's
/// `.json` files and the older or other forms it may keep beside them (`.hl`, `.thl`,
/// `.lhl`, `.ohl`), by their exact lower-case ending. Anything else there (a `.bak`,
/// `desktop.ini`, a write's temporary file) is never carried, nor removed.
pub fn highlight_file(name: &str) -> bool {
    [".json", ".hl", ".thl", ".lhl", ".ohl"].iter().any(|e| name.ends_with(e))
}

/// Every kind of many files, whether or not yet one of [`Kind::ALL`].
pub(crate) const FOLDER_KINDS: &[Kind] = &[Kind::Highlights];

/// The folder kind whose file `rel` is, if any (see [`FOLDER_KINDS`]).
pub(crate) fn folder_kind_of(rel: &RelName) -> Option<Kind> {
    FOLDER_KINDS.iter().copied().find(|k| k.shape().owns(rel))
}

/// Whether `rel` is a Highlights file whose format the app knows: `groups_hl.json` (NPC
/// tags) or a `*_thl.json` (a region's tile markers), each an object of string arrays the
/// game writes in any order.
fn understood(rel: &RelName) -> bool {
    Kind::Highlights.shape().owns(rel) && rel.0.split_once('/').is_some_and(|(_, n)| n == "groups_hl.json" || n.ends_with("_thl.json"))
}

/// `data`, the file `rel`, in the one form that ignores what the game changes without
/// changing what it means, when `rel` is [`understood`] and `data` is an object of string
/// arrays (each key once): its keys sorted, each array sorted (repeats kept), written
/// without whitespace. `None` for any other file or content: it is only ever compared as
/// it is.
pub(crate) fn canonical(rel: &RelName, data: &[u8]) -> Option<Vec<u8>> {
    if !understood(rel) {
        return None;
    }
    let StringArrays(mut map) = serde_json::from_slice(data).ok()?;
    map.sort_by(|a, b| a.0.cmp(&b.0));
    if map.windows(2).any(|w| w[0].0 == w[1].0) {
        return None;
    }
    let mut out = String::from("{");
    for (i, (key, mut vals)) in map.into_iter().enumerate() {
        vals.sort();
        let vals: Vec<String> = vals.iter().map(|v| json_string(v)).collect();
        out.push_str(&format!("{}{}:[{}]", if i == 0 { "" } else { "," }, json_string(&key), vals.join(",")));
    }
    out.push('}');
    Some(out.into_bytes())
}

/// `s` as a JSON string.
fn json_string(s: &str) -> String {
    serde_json::to_string(s).expect("a string always serialises")
}

/// A JSON object of string arrays, its entries as written (a key twice kept twice).
struct StringArrays(Vec<(String, Vec<String>)>);

impl<'de> serde::Deserialize<'de> for StringArrays {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Entries;
        impl<'de> serde::de::Visitor<'de> for Entries {
            type Value = StringArrays;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("an object of string arrays")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut m: A) -> Result<StringArrays, A::Error> {
                let mut out = Vec::new();
                while let Some(entry) = m.next_entry::<String, Vec<String>>()? {
                    out.push(entry);
                }
                Ok(StringArrays(out))
            }
        }
        d.deserialize_map(Entries)
    }
}

/// Why `data`, the Highlights file `rel`, looks damaged: one whose format the app knows
/// ([`understood`]) that is empty or not JSON. Any other file never does.
pub fn highlights_damage(rel: &RelName, data: &[u8]) -> Option<String> {
    if !understood(rel) {
        return None;
    }
    if data.is_empty() {
        return Some("it is empty".into());
    }
    serde_json::from_slice::<serde::de::IgnoredAny>(data).err().map(|e| format!("it is not valid JSON: {e}"))
}

impl From<FileKind> for Kind {
    fn from(k: FileKind) -> Kind {
        Kind::File(k)
    }
}

/// A file relative to an account folder or a backup set: one or two parts joined by '/',
/// each `[A-Za-z0-9._ -]+`, never starting with '.' (so never `..`, nor the app's own
/// `.complete`, `.origin-*` and temporary folders) nor ending with '.' or ' ' (which
/// Windows drops, making two names one file).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RelName(String);

impl RelName {
    pub fn new(s: &str) -> Option<RelName> {
        let part_ok = |p: &str| {
            !p.is_empty()
                && !p.starts_with('.')
                && !p.ends_with(['.', ' '])
                && p.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b' ' | b'-'))
                && !windows_device(p)
        };
        let parts: Vec<&str> = s.split('/').collect();
        (parts.len() <= 2 && parts.iter().all(|p| part_ok(p))).then(|| RelName(s.to_string()))
    }

    /// The game file `k`'s name.
    pub fn of(k: FileKind) -> RelName {
        RelName(k.file_name().to_string())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Its path in folder `base`.
    pub fn path_in(&self, base: &Path) -> PathBuf {
        self.0.split('/').fold(base.to_path_buf(), |p, part| p.join(part))
    }
}

/// Whether `part` names a Windows device (CON, PRN, AUX, NUL, COM1-9, LPT1-9, any case),
/// with or without an extension: no file can be so named there.
fn windows_device(part: &str) -> bool {
    let stem = part.split('.').next().unwrap_or_default().trim_end_matches(' ').to_ascii_uppercase();
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || matches!(stem.as_bytes(), [b'C', b'O', b'M', d] | [b'L', b'P', b'T', d] if (b'1'..=b'9').contains(d))
}

impl std::fmt::Display for RelName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// A file of a set that couldn't be read ([`read_set_with`]): its name and why, read as
/// `<name>: <why>`. Its error's kind is the file's error's.
#[derive(Debug)]
pub struct SetFileError {
    pub name: RelName,
    pub error: io::Error,
}

impl std::fmt::Display for SetFileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.name, self.error)
    }
}

impl std::error::Error for SetFileError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.error)
    }
}

/// A kind's files and their bytes; empty when it has none.
pub type FileSet = BTreeMap<RelName, Vec<u8>>;

/// The names of `shape`'s files in folder `base`, sorted. A missing file or folder is
/// none; a folder that can't be listed (or isn't one) is an error, never none.
pub fn names_in(fs: &dyn Fs, shape: &Shape, base: &Path) -> io::Result<Vec<RelName>> {
    match shape {
        Shape::One(name) => {
            let rel = one_name(name)?;
            Ok(fs.info(&rel.path_in(base))?.map(|_| rel).into_iter().collect())
        }
        Shape::Folder { .. } => folder_names(fs, shape, base),
    }
}

/// A [`Shape::One`]'s name as a [`RelName`]; a shape naming no valid file is an error.
pub(crate) fn one_name(name: &str) -> io::Result<RelName> {
    RelName::new(name).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, format!("not a file name: {name:?}")))
}

/// The files of a folder-shaped `shape` in `base`, sorted: its folder's plain files
/// whose names it accepts and are valid names; subfolders, links and other names are
/// none of its files. A missing folder (a sure `NotFound`) has none.
fn folder_names(fs: &dyn Fs, shape: &Shape, base: &Path) -> io::Result<Vec<RelName>> {
    Ok(folder_state(fs, shape, base)?.unwrap_or_default())
}

/// [`folder_names`], telling a folder that is surely missing (`None`) from an empty one
/// (`Some` of none): a copy pulled by an older version has no `Highlights/`, which is not
/// "it had none". A folder that can't be listed is an error, never either. `None` for a
/// [`Shape::One`].
pub(crate) fn folder_state(fs: &dyn Fs, shape: &Shape, base: &Path) -> io::Result<Option<Vec<RelName>>> {
    let Shape::Folder { dir, .. } = shape else { return Ok(None) };
    match fs.list_entries(&base.join(dir)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        listed => names_listed(shape, dir, listed).map(Some),
    }
}

/// The files of a folder-shaped `shape` in its folder `dir`, from that folder's listing
/// `listed` (see [`folder_names`]). Two of them named alike but for case are an
/// `InvalidData` error (one file on Windows), so every caller refuses such a folder. Only
/// the names the shape carries are compared: a file it never carries (`X.JSONX`, a `.bak`)
/// clashes with nothing, since it never travels.
fn names_listed(shape: &Shape, dir: &str, listed: io::Result<Vec<Entry>>) -> io::Result<Vec<RelName>> {
    let entries = match listed {
        Ok(e) => e,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut names: Vec<RelName> = entries
        .into_iter()
        .filter(|e| e.kind == EntryKind::File)
        .filter_map(|e| RelName::new(&format!("{dir}/{}", e.name)))
        .filter(|r| shape.owns(r))
        .collect();
    names.sort();
    // Two names equal ignoring case are one file on Windows: neither is carried as it is.
    let mut folded: Vec<String> = names.iter().map(|n| n.0.to_ascii_lowercase()).collect();
    folded.sort();
    if let Some(w) = folded.windows(2).find(|w| w[0] == w[1]) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, format!("two files named {} but for case: they would be one file on Windows", w[0])));
    }
    Ok(names)
}

/// `shape`'s files in folder `base` and their bytes ([`names_in`], then all read in one
/// batch, [`Fs::read_many`]: on the phone one root command). A file listed that can't be
/// read (gone meanwhile included), or a batch that answers for fewer, is an error; a
/// file's names it.
pub fn read_set(fs: &dyn Fs, shape: &Shape, base: &Path) -> io::Result<FileSet> {
    read_set_with(fs, shape, base, &[], false).map(|(set, _)| set)
}

/// How long [`read_set_with`] waits before reading again files listed but missing.
const GONE_PAUSE: std::time::Duration = std::time::Duration::from_millis(200);

/// [`read_set`], with the files `also` read in the same batch: their reads, in order,
/// beside the set (one that fails is only its own error). With none of `shape`'s files and
/// nothing `also`, nothing is read. With `gone_absent`, a file listed but gone when read
/// (surely missing, `NotFound`, after the reads [`Fs::read_many`] tries again, and once
/// more after a pause) is none of the set, as if it had not been listed: the set is the folder at a moment (the game
/// deletes and makes its Highlights files anew as it runs). Any other failure is still an
/// error.
pub fn read_set_with(fs: &dyn Fs, shape: &Shape, base: &Path, also: &[PathBuf], gone_absent: bool) -> io::Result<(FileSet, Vec<io::Result<Vec<u8>>>)> {
    let names = names_in(fs, shape, base)?;
    let paths: Vec<PathBuf> = names.iter().map(|n| n.path_in(base)).chain(also.iter().cloned()).collect();
    if paths.is_empty() {
        return Ok((FileSet::new(), Vec::new()));
    }
    let mut read = fs.read_many(&paths);
    if read.len() != paths.len() {
        return Err(io::Error::other(format!("{} files read of {}", read.len(), paths.len())));
    }
    let extra = read.split_off(names.len());
    if gone_absent {
        // A file listed then missing may be caught between the game deleting it and
        // making it anew: read once more, after a pause, before it is taken as gone.
        let gone: Vec<usize> = read.iter().enumerate().filter(|(_, r)| r.as_ref().is_err_and(|e| e.kind() == io::ErrorKind::NotFound)).map(|(i, _)| i).collect();
        if !gone.is_empty() {
            std::thread::sleep(GONE_PAUSE);
            // A caching `Fs` (the job's) remembers the miss: ask the disk again.
            let again: Vec<PathBuf> = gone.iter().map(|&i| paths[i].clone()).collect();
            again.iter().for_each(|p| fs.forget(p));
            let again = fs.read_many(&again);
            for (i, r) in gone.into_iter().zip(again) {
                read[i] = r;
            }
        }
    }
    let set = names
        .into_iter()
        .zip(read)
        .filter(|(_, r)| !(gone_absent && r.as_ref().is_err_and(|e| e.kind() == io::ErrorKind::NotFound)))
        .map(|(n, r)| r.map(|d| (n.clone(), d)).map_err(|e| io::Error::new(e.kind(), SetFileError { name: n.clone(), error: e })))
        .collect::<io::Result<FileSet>>()?;
    Ok((set, extra))
}

/// For each `(shape, base)`, its files in `base` and what they are, sorted by name (empty
/// when it has none), in order. Every folder is listed first, all in one batch
/// ([`Fs::list_entries_many`]), then every file is checked in one ([`Fs::stat_many`]): on
/// the phone one root command each (none without a folder or a file). Strict as
/// [`names_in`]: a set whose folder can't be listed or a file can't be checked is an
/// error.
pub fn stat_sets(fs: &dyn Fs, sets: &[(Shape, PathBuf)]) -> Vec<io::Result<Vec<(RelName, FileInfo)>>> {
    let folders: Vec<PathBuf> = sets
        .iter()
        .filter_map(|(shape, base)| match shape {
            Shape::Folder { dir, .. } => Some(base.join(dir)),
            Shape::One(_) => None,
        })
        .collect();
    let listed = if folders.is_empty() { Vec::new() } else { fs.list_entries_many(&folders) };
    let whole = listed.len() == folders.len();
    let mut listed = listed.into_iter();
    // Each set's names to check (a folder's from its listing), or why it can't be.
    let named: Vec<io::Result<Vec<RelName>>> = sets
        .iter()
        .map(|(shape, _)| match shape {
            Shape::One(name) => one_name(name).map(|r| vec![r]),
            Shape::Folder { dir, .. } => match listed.next().filter(|_| whole) {
                Some(l) => names_listed(shape, dir, l),
                None => Err(io::Error::other(format!("{dir}/ not listed"))),
            },
        })
        .collect();
    let paths: Vec<PathBuf> =
        named.iter().zip(sets).flat_map(|(n, (_, base))| n.iter().flatten().map(|r| r.path_in(base)).collect::<Vec<_>>()).collect();
    let mut checked = if paths.is_empty() { Vec::new() } else { fs.stat_many(&paths) }.into_iter();
    named
        .into_iter()
        .map(|n| {
            let mut out = Vec::new();
            let mut failed = None;
            for rel in n? {
                match checked.next().unwrap_or_else(|| Err(io::Error::other("not checked"))) {
                    Ok(Some(info)) => out.push((rel, info)),
                    Ok(None) => {}
                    Err(e) => failed = failed.or(Some(e)),
                }
            }
            failed.map_or(Ok(out), Err)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::MemFs;

    const BASE: &str = "/u/123";

    fn json(n: &str) -> bool {
        n.ends_with(".json")
    }

    /// A made-up folder-shaped kind's shape: `Tst/*.json`.
    const TST: Shape = Shape::Folder { dir: "Tst", accepts: json };

    fn rel(s: &str) -> RelName {
        RelName::new(s).unwrap_or_else(|| panic!("{s}"))
    }

    fn rels(v: &[&str]) -> Vec<RelName> {
        v.iter().map(|s| rel(s)).collect()
    }

    #[test]
    fn rel_name_rules() {
        for good in ["entryswaps.dat", "entryswapsalt.dat", "preferences2.dat", "Tst/50_50_thl.json", "Highlights/groups_hl.json", "a b-c_d.e", "x..y"] {
            assert_eq!(RelName::new(good).map(|r| r.as_str().to_string()), Some(good.to_string()), "{good}");
        }
        for bad in [
            "", "..", ".", "../x", "x/..", "x/../y", "/abs", "/abs/x", "C:/x", "C:x", r"\x", r"a\b", ".complete", ".origin-pc", "Tst/.hidden.json", ".tmp-1/x",
            "a/b/c", "a//b", "a/", "/", "a.", "a ", "Tst/x.json ", "é.json", "a\nb", "a:b", "a*b",
        ] {
            assert_eq!(RelName::new(bad), None, "{bad:?}");
        }
        for k in FileKind::ALL {
            assert_eq!(RelName::of(k).as_str(), k.file_name());
        }
        assert_eq!(rel("Tst/x.json").path_in(Path::new("/b")), Path::new("/b").join("Tst").join("x.json"));
        assert_eq!(rel("preferences2.dat").path_in(Path::new("/b")), Path::new("/b").join("preferences2.dat"));
    }

    /// Windows device names are no files there, with or without an extension, in any case.
    #[test]
    fn rel_name_refuses_windows_device_names() {
        for bad in ["CON", "prn", "Aux.json", "NUL", "Tst/NUL.json", "nul.tar.gz", "COM1", "com9.dat", "LPT1", "Tst/lpt9.json", "NUL /x.json", "CON/x.json"] {
            assert_eq!(RelName::new(bad), None, "{bad:?}");
        }
        for good in ["CONSOLE.json", "Tst/nullable.json", "COM0", "COM10.dat", "LPT", "auxiliary", "Tst/con_hl.json", "xNUL"] {
            assert!(RelName::new(good).is_some(), "{good:?}");
        }
    }

    #[test]
    fn kinds_are_the_three_files_then_highlights() {
        assert_eq!(Kind::ALL.len(), FileKind::ALL.len() + 1, "the three files, then Highlights");
        assert_eq!(Kind::ALL.last(), Some(&Kind::Highlights));
        assert_eq!(Kind::Highlights.order(), FileKind::ALL.len());
        assert_eq!(Kind::owning(&rel("Highlights/groups_hl.json")), Some(Kind::Highlights));
        for (i, (k, f)) in Kind::ALL.iter().zip(FileKind::ALL).enumerate() {
            assert_eq!(*k, Kind::from(f));
            assert_eq!(k.single(), Some(f));
            assert!(k.finds_account());
            assert_eq!(k.order(), i);
            assert!(matches!(k.shape(), Shape::One(n) if n == f.file_name()));
            assert_eq!(Kind::owning(&RelName::of(f)), Some(*k));
        }
        for none in ["other.dat", "Tst/x.json", "Highlights/x.bak"] {
            assert_eq!(Kind::owning(&rel(none)), None, "{none}");
        }
    }

    #[test]
    fn shapes_own_their_names() {
        let one = Shape::One("preferences2.dat");
        assert!(one.owns(&rel("preferences2.dat")));
        assert!(!one.owns(&rel("entryswaps.dat")));
        assert!(!one.owns(&rel("Tst/preferences2.dat")));
        assert!(TST.owns(&rel("Tst/50_50_thl.json")));
        for no in ["Tst/x.txt", "Other/x.json", "x.json", "Tst"] {
            assert!(!TST.owns(&rel(no)), "{no}");
        }
    }

    #[test]
    fn names_in_one_file() {
        let fs = MemFs::new();
        let one = Shape::One("entryswaps.dat");
        assert_eq!(names_in(&fs, &one, Path::new(BASE)).unwrap(), vec![], "no folder at all");
        fs.put(&format!("{BASE}/entryswaps.dat"), b"1\n");
        assert_eq!(names_in(&fs, &one, Path::new(BASE)).unwrap(), rels(&["entryswaps.dat"]));
        assert_eq!(names_in(&fs, &Shape::One("preferences2.dat"), Path::new(BASE)).unwrap(), vec![]);
        fs.fail_reads_under(BASE);
        assert!(names_in(&fs, &one, Path::new(BASE)).is_err(), "a failed check is not missing");
    }

    #[test]
    fn names_in_a_folder() {
        let fs = MemFs::new();
        fs.put(&format!("{BASE}/entryswaps.dat"), b"1\n");
        assert_eq!(names_in(&fs, &TST, Path::new(BASE)).unwrap(), vec![], "a missing folder is empty");
        for f in ["b.json", "a.json", "notes.txt", ".hidden.json", "x.json.tmp", "sub/c.json", "bad:name.json"] {
            fs.put(&format!("{BASE}/Tst/{f}"), f.as_bytes());
        }
        fs.mkdir(&format!("{BASE}/Tst/dir.json"));
        fs.put(&format!("{BASE}/Other/d.json"), b"d");
        assert_eq!(names_in(&fs, &TST, Path::new(BASE)).unwrap(), rels(&["Tst/a.json", "Tst/b.json"]));
        fs.fail_reads_under(&format!("{BASE}/Tst"));
        assert!(names_in(&fs, &TST, Path::new(BASE)).is_err(), "an unlisted folder is an error");
        // A file where the folder should be is no folder of files: an error.
        let fs = MemFs::new();
        fs.put(&format!("{BASE}/Tst"), b"x");
        assert!(names_in(&fs, &TST, Path::new(BASE)).is_err());
    }

    #[test]
    fn read_set_equals_the_reads() {
        let fs = MemFs::new();
        let base = Path::new(BASE);
        assert_eq!(read_set(&fs, &TST, base).unwrap(), FileSet::new());
        assert_eq!(read_set(&fs, &Shape::One("entryswaps.dat"), base).unwrap(), FileSet::new());
        fs.put(&format!("{BASE}/entryswaps.dat"), b"1\nswap\n");
        fs.put(&format!("{BASE}/Tst/50_50_thl.json"), b"{\"6\":[]}");
        fs.put(&format!("{BASE}/Tst/groups_hl.json"), b"{}");
        fs.put(&format!("{BASE}/Tst/skip.txt"), b"no");
        let want = |names: &[&str]| -> FileSet { names.iter().map(|n| (rel(n), fs.read(&rel(n).path_in(base)).unwrap())).collect() };
        assert_eq!(read_set(&fs, &TST, base).unwrap(), want(&["Tst/50_50_thl.json", "Tst/groups_hl.json"]));
        assert_eq!(read_set(&fs, &Shape::One("entryswaps.dat"), base).unwrap(), want(&["entryswaps.dat"]));
        // A file listed that is gone by its read: an error, not a smaller set.
        fs.vanish_on_read(&format!("{BASE}/Tst/groups_hl.json"));
        assert!(read_set(&fs, &TST, base).is_err());
        // Read as a moment of the folder: none of the set, as if not listed.
        assert_eq!(read_set_with(&fs, &TST, base, &[], true).unwrap().0, want(&["Tst/50_50_thl.json"]));
        // Missing once only (made anew): read again, it is there.
        fs.clear_failures();
        fs.vanish_reads(&format!("{BASE}/Tst/groups_hl.json"), 1);
        assert_eq!(read_set_with(&fs, &TST, base, &[], true).unwrap().0, want(&["Tst/50_50_thl.json", "Tst/groups_hl.json"]));
        fs.vanish_reads(&format!("{BASE}/Tst/groups_hl.json"), 1);
        assert!(read_set(&fs, &TST, base).is_err(), "strict: not read again");
        fs.clear_failures();
        // Any other failure is still an error.
        fs.fail_reads_under(&format!("{BASE}/Tst/50_50_thl.json"));
        assert!(read_set_with(&fs, &TST, base, &[], true).is_err());
    }

    /// The read once more after a pause asks the disk again through the job's
    /// [`crate::cache::CachedFs`], which would otherwise answer from what it remembered.
    #[test]
    fn gone_file_read_again_through_the_cache() {
        let mem = MemFs::new();
        let base = Path::new(BASE);
        mem.put(&format!("{BASE}/Tst/50_50_thl.json"), b"{\"6\":[]}");
        mem.put(&format!("{BASE}/Tst/groups_hl.json"), b"{}");
        mem.vanish_reads(&format!("{BASE}/Tst/groups_hl.json"), 1);
        let fs = crate::cache::CachedFs::new(mem);
        let set = read_set_with(&fs, &TST, base, &[], true).unwrap().0;
        assert_eq!(set.len(), 2, "made anew: read again, it is there");
        assert_eq!(set.get(&rel("Tst/groups_hl.json")).map(Vec::as_slice), Some(&b"{}"[..]));
    }

    /// Every set's files checked in one batch, each set's result in its place; a set that
    /// can't be listed or checked fails alone.
    #[test]
    fn stat_sets_in_one_batch() {
        use crate::fs::counting::Counting;
        let mem = MemFs::new();
        mem.put("/a/entryswaps.dat", b"12345");
        mem.put("/a/Tst/x.json", b"xx");
        mem.put("/a/Tst/y.txt", b"y");
        mem.put("/b/Tst/z.json", b"zzz");
        mem.mkdir("/c");
        mem.put("/d/entryswaps.dat", b"1");
        mem.fail_reads_under("/d");
        let fs = Counting::new(mem);
        let one = Shape::One("entryswaps.dat");
        let sets = [(one, "/a"), (TST, "/a"), (one, "/b"), (TST, "/b"), (TST, "/c"), (one, "/d"), (TST, "/d")].map(|(s, b)| (s, PathBuf::from(b)));
        let got = stat_sets(&fs, &sets);
        assert_eq!(fs.of("stat_many"), 1, "{:?}", fs.calls());
        assert_eq!(fs.of("info"), 0, "{:?}", fs.calls());
        let shown: Vec<Result<Vec<(String, u64)>, ()>> =
            got.into_iter().map(|r| r.map(|v| v.into_iter().map(|(n, i)| (n.to_string(), i.size)).collect()).map_err(|_| ())).collect();
        let ok = |v: &[(&str, u64)]| Ok(v.iter().map(|(n, s)| (n.to_string(), *s)).collect());
        assert_eq!(shown, vec![ok(&[("entryswaps.dat", 5)]), ok(&[("Tst/x.json", 2)]), ok(&[]), ok(&[("Tst/z.json", 3)]), ok(&[]), Err(()), Err(())]);
        // Nothing to check: no batch at all.
        fs.reset();
        assert!(stat_sets(&fs, &[]).is_empty());
        assert_eq!(fs.total(), 0);
    }

    /// A folder's files are read in one batch ([`Fs::read_many`]), and every folder of
    /// many sets is listed in one ([`Fs::list_entries_many`]): on the phone one root
    /// command each, however many files or sets. Sets of one file list nothing.
    #[test]
    fn read_set_and_stat_sets_batch() {
        use crate::fs::counting::Counting;
        let mem = MemFs::new();
        for f in ["a.json", "b.json", "c.json", "skip.txt"] {
            mem.put(&format!("/a/Tst/{f}"), f.as_bytes());
        }
        mem.put("/a/entryswaps.dat", b"12345");
        mem.put("/b/Tst/z.json", b"zzz");
        mem.mkdir("/c");
        mem.put("/d/Tst/x.json", b"x");
        mem.fail_reads_under("/d/Tst");
        let fs = Counting::new(mem);
        let base = Path::new("/a");
        let set = read_set(&fs, &TST, base).unwrap();
        assert_eq!(set.keys().cloned().collect::<Vec<_>>(), rels(&["Tst/a.json", "Tst/b.json", "Tst/c.json"]));
        assert_eq!(set[&rel("Tst/b.json")], b"b.json");
        assert_eq!(fs.calls(), std::collections::BTreeMap::from([("list_entries", 1), ("read_many", 1)]));
        fs.reset();
        assert_eq!(read_set(&fs, &TST, Path::new("/c")).unwrap(), FileSet::new());
        assert_eq!(fs.calls(), std::collections::BTreeMap::from([("list_entries", 1)]), "nothing to read, no batch");
        fs.reset();
        let one = Shape::One("entryswaps.dat");
        let sets = [(TST, "/a"), (one, "/a"), (TST, "/b"), (TST, "/c"), (TST, "/d")].map(|(s, b)| (s, PathBuf::from(b)));
        let got = stat_sets(&fs, &sets);
        assert_eq!(fs.calls(), std::collections::BTreeMap::from([("list_entries_many", 1), ("stat_many", 1)]));
        let shown: Vec<Result<Vec<String>, ()>> = got.into_iter().map(|r| r.map(|v| v.into_iter().map(|(n, _)| n.to_string()).collect()).map_err(|_| ())).collect();
        let ok = |v: &[&str]| Ok(v.iter().map(|s| s.to_string()).collect());
        assert_eq!(shown, vec![ok(&["Tst/a.json", "Tst/b.json", "Tst/c.json"]), ok(&["entryswaps.dat"]), ok(&["Tst/z.json"]), ok(&[]), Err(())]);
        fs.reset();
        stat_sets(&fs, &[(one, PathBuf::from("/a")), (one, PathBuf::from("/b"))]);
        assert_eq!(fs.calls(), std::collections::BTreeMap::from([("stat_many", 1)]), "no folder, no listing");
    }

    /// The Highlights kind: a folder of the game's highlight files, carrying only the
    /// endings it knows; the last of the kinds carried.
    #[test]
    fn highlights_name_rules() {
        let k = Kind::Highlights;
        assert!(matches!(k.shape(), Shape::Folder { dir: "Highlights", .. }));
        assert_eq!(k.single(), None);
        assert!(!k.finds_account());
        assert_eq!(k.shown(), "Highlights/");
        assert!(Kind::ALL.contains(&k), "carried: the operations mirror it");
        for f in FileKind::ALL {
            assert_eq!(Kind::from(f).shown(), f.file_name());
        }
        for good in ["groups_hl.json", "50_50_thl.json", "a.hl", "a.thl", "a.lhl", "a.ohl", "notes.json"] {
            let r = rel(&format!("Highlights/{good}"));
            assert!(k.shape().owns(&r), "{good}");
            assert_eq!(folder_kind_of(&r), Some(k), "{good}");
        }
        for bad in ["Highlights/groups_hl.json.bak", "Highlights/desktop.ini", "Highlights/a.JSON", "Highlights/a.hlx", "Highlights/x_thl.json.tmp", "Other/groups_hl.json", "groups_hl.json", "Highlights"] {
            assert!(!k.shape().owns(&rel(bad)), "{bad}");
            assert_eq!(folder_kind_of(&rel(bad)), None, "{bad}");
        }
        for f in FileKind::ALL {
            assert_eq!(folder_kind_of(&RelName::of(f)), None);
        }
        let fs = MemFs::new();
        for f in ["groups_hl.json", "50_50_thl.json", "a.ohl", "a.bak", "desktop.ini", ".osrs-tmp.123", ".groups_hl.json.osrs-tmp"] {
            fs.put(&format!("{BASE}/Highlights/{f}"), b"{}");
        }
        fs.mkdir(&format!("{BASE}/Highlights/sub.json"));
        assert_eq!(names_in(&fs, &k.shape(), Path::new(BASE)).unwrap(), rels(&["Highlights/50_50_thl.json", "Highlights/a.ohl", "Highlights/groups_hl.json"]));
    }

    /// Two files named alike but for case are one file on Windows: the folder is refused
    /// alike everywhere it is listed (one file each, a listing and a batch of them).
    #[test]
    fn names_equal_ignoring_case_are_an_error() {
        let fs = MemFs::new();
        fs.put("/a/Tst/Groups.json", b"1");
        fs.put("/a/Tst/groups.json", b"2");
        fs.put("/a/Tst/other.json", b"3");
        fs.put("/b/Tst/x.json", b"4");
        // A name the shape doesn't carry is no clash.
        fs.put("/b/Tst/X.JSONX", b"5");
        let err = names_in(&fs, &TST, Path::new("/a")).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData, "{err}");
        assert!(read_set(&fs, &TST, Path::new("/a")).is_err());
        let got = stat_sets(&fs, &[(TST, PathBuf::from("/a")), (TST, PathBuf::from("/b"))]);
        assert!(matches!(&got[0], Err(e) if e.kind() == io::ErrorKind::InvalidData), "{got:?}");
        assert_eq!(got[1].as_ref().map(|v| v.len()).ok(), Some(1), "{got:?}");
        assert_eq!(names_in(&fs, &TST, Path::new("/b")).unwrap(), rels(&["Tst/x.json"]));
    }

    /// Only a Highlights file whose format is known looks damaged, when empty or not JSON.
    #[test]
    fn highlights_damage_only_for_known_files() {
        let groups = rel("Highlights/groups_hl.json");
        let thl = rel("Highlights/50_50_thl.json");
        for r in [&groups, &thl] {
            assert_eq!(highlights_damage(r, b"{\"6\":[\"2|Man|Talk\"]}"), None, "{r}");
            assert_eq!(highlights_damage(r, b"[1, {\"a\": null}]"), None, "valid JSON of another shape: {r}");
            assert_eq!(highlights_damage(r, b"").as_deref(), Some("it is empty"), "{r}");
            assert!(highlights_damage(r, b"{\"6\":[\"2|Man").is_some_and(|w| w.starts_with("it is not valid JSON")), "cut short: {r}");
        }
        for other in ["Highlights/notes.json", "Highlights/a.hl", "Tst/groups_hl.json", "preferences2.dat"] {
            assert_eq!(highlights_damage(&rel(other), b""), None, "{other}");
            assert_eq!(highlights_damage(&rel(other), b"{"), None, "{other}");
        }
    }

    /// A batch read that answers fewer files than asked, or a file it can't read, is an
    /// error, never a smaller set.
    #[test]
    fn read_set_never_shrinks() {
        struct Short(MemFs);
        impl Fs for Short {
            fn read(&self, p: &Path) -> io::Result<Vec<u8>> {
                self.0.read(p)
            }
            fn write(&self, p: &Path, d: &[u8]) -> io::Result<()> {
                self.0.write(p, d)
            }
            fn info(&self, p: &Path) -> io::Result<Option<FileInfo>> {
                self.0.info(p)
            }
            fn is_dir(&self, p: &Path) -> io::Result<bool> {
                self.0.is_dir(p)
            }
            fn create_dir_all(&self, p: &Path) -> io::Result<()> {
                self.0.create_dir_all(p)
            }
            fn fix_app_perms(&self, p: &Path) -> io::Result<Option<String>> {
                self.0.fix_app_perms(p)
            }
            fn game_running(&self) -> io::Result<bool> {
                self.0.game_running()
            }
            fn stop_game(&self) -> io::Result<()> {
                self.0.stop_game()
            }
            fn list_dir(&self, p: &Path) -> io::Result<Vec<String>> {
                self.0.list_dir(p)
            }
            fn list_entries(&self, p: &Path) -> io::Result<Vec<crate::fs::Entry>> {
                self.0.list_entries(p)
            }
            fn remove_dir_all(&self, p: &Path) -> io::Result<()> {
                self.0.remove_dir_all(p)
            }
            fn read_many(&self, paths: &[PathBuf]) -> Vec<io::Result<Vec<u8>>> {
                paths.iter().skip(1).map(|p| self.0.read(p)).collect()
            }
            fn list_entries_many(&self, dirs: &[PathBuf]) -> Vec<io::Result<Vec<crate::fs::Entry>>> {
                dirs.iter().skip(1).map(|d| self.0.list_entries(d)).collect()
            }
        }
        let mem = MemFs::new();
        mem.put("/a/Tst/a.json", b"1");
        mem.put("/a/Tst/b.json", b"2");
        mem.put("/b/Tst/c.json", b"3");
        let fs = Short(mem);
        assert!(read_set(&fs, &TST, Path::new("/a")).is_err());
        let got = stat_sets(&fs, &[(TST, PathBuf::from("/a")), (TST, PathBuf::from("/b"))]);
        assert!(got.iter().all(Result::is_err), "{got:?}");
    }
}
