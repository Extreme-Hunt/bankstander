//! The sync record: per account, the content hash of each game file and of its copy as
//! they were after the last pull, push, Save or Restore to the game of that file, in
//! `current/<key>/synced.txt`. Copy reads it to warn before it replaces changes made since
//! (see `ops::copy_conflicts`). A Save or Restore to the game writes the line of each file
//! whose game file and copy both hold the written bytes after it. A Save to a folder of
//! copies leaves it alone.
//!
//! One line per file: `<file name> <game hash> <copy hash>` (the name relative to the
//! account folder, only the names its [`RecordFile`] accepts), each hash 16 hex digits, or
//! `-` for a copy hash not known (a push from another account's copy to an account
//! without a line for that file), and in `synced-highlights.txt` only, `-` for a game hash
//! of a file gone from the game (a push or restore removed it; its copy hash is kept, so
//! an edited copy is still told). A record that is missing, can't be read or has any
//! line it doesn't understand counts as no record: nothing is warned about. A record that
//! can't be read is never written over: a run keeps it and says so. A damaged one (read,
//! but not understood) is moved aside by the next run that records, as
//! `synced.txt.damaged`, and a fresh record is started (see `ops::record_synced`).
//!
//! The Highlights folder's files have their own record, `synced-highlights.txt`, in the
//! same form ([`SYNCED_HIGHLIGHTS`]), so `synced.txt` keeps only the three game files'
//! lines and an older version still understands it. A file's hash is its [`sync_hash`]:
//! of the bytes, but for a Highlights file whose format is known, of its one form
//! (`kind::canonical`), so a file the game only reordered is unchanged.

use crate::fs::Fs;
use crate::kind::{canonical, Kind, RelName};
use crate::layout::{AccountId, Layout};
use std::collections::HashMap;
use std::io;
use std::path::PathBuf;

/// The record's file name in `current/<key>/`. It is not a game file: everything that
/// handles an account's files goes by `FileKind`, never by listing the folder.
pub const SYNCED_FILE: &str = "synced.txt";

/// A 64-bit FNV-1a hash of `b`.
pub fn content_hash(b: &[u8]) -> u64 {
    b.iter().fold(0xcbf2_9ce4_8422_2325, |h, x| (h ^ u64::from(*x)).wrapping_mul(0x0000_0100_0000_01b3))
}

/// The hash of `data`, the file `rel`, as the sync record keeps it: the [`content_hash`]
/// of its bytes, or for a Highlights file whose format is known, of its one form (see
/// `kind::canonical`), so a file the game rewrote in another order hashes the same. The
/// three game files always hash as bytes.
pub fn sync_hash(rel: &RelName, data: &[u8]) -> u64 {
    canonical(rel, data).map_or_else(|| content_hash(data), |c| content_hash(&c))
}

/// Whether `a` and `b`, two contents of the file `rel`, hold the same: the same bytes, or
/// for a Highlights file whose format is known, the same one form (see [`sync_hash`]).
pub fn same_content(rel: &RelName, a: &[u8], b: &[u8]) -> bool {
    a == b || canonical(rel, a).is_some_and(|ca| canonical(rel, b).is_some_and(|cb| ca == cb))
}

/// Which side of a sync has changed since the last one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    /// The game file (a push would replace it).
    Game,
    /// The copy in `current/<key>/` (a pull would replace it).
    Copy,
}

/// `account`'s `kind` file changed on `side` since the last sync, and the run would
/// replace it with something else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    pub account: AccountId,
    pub kind: Kind,
    pub side: Side,
}

/// A file whose check failed: `why` it couldn't be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unchecked {
    pub account: AccountId,
    pub kind: Kind,
    pub why: String,
}

/// What a conflict check found: the files changed since the last sync that the run would
/// replace, and the files it could not check.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Found {
    pub conflicts: Vec<Conflict>,
    pub unchecked: Vec<Unchecked>,
}

impl Found {
    /// Nothing to say before the run.
    pub fn is_empty(&self) -> bool {
        self.conflicts.is_empty() && self.unchecked.is_empty()
    }
}

/// One file's line: the hashes after its last sync (`game`: `None` when a push or
/// restore removed the game file; `copy`: `None` when not known).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Synced {
    pub game: Option<u64>,
    pub copy: Option<u64>,
}

/// A record: each file's line, by its name in the account folder.
pub(crate) type Record = HashMap<RelName, Synced>;

/// A record file in `current/<key>/`: its `name`, and the file names its lines may have.
/// A line of any other name makes the record damaged. `about`: how a failed line names
/// what it records, before "sync state" (empty, or a word and a space).
#[derive(Debug, Clone, Copy)]
pub(crate) struct RecordFile {
    pub name: &'static str,
    pub accepts: fn(&RelName) -> bool,
    pub about: &'static str,
    /// Its lines may say a game file is gone (`-` for its game hash); `synced.txt`'s never
    /// do, so an older version still understands it.
    pub game_gone: bool,
}

/// `synced.txt`: the lines of the three game files, and of no other name, so a version
/// that knows only these always understands it.
pub(crate) const SYNCED: RecordFile = RecordFile { name: SYNCED_FILE, accepts: |r| Kind::owning(r).is_some_and(|k| k.single().is_some()), about: "", game_gone: false };

/// `synced-highlights.txt`: the lines of the Highlights folder's files, and of no other.
pub(crate) const SYNCED_HIGHLIGHTS: RecordFile = RecordFile { name: "synced-highlights.txt", accepts: |r| Kind::Highlights.shape().owns(r), about: "Highlights ", game_gone: true };

/// Every record file, in the order a run writes them.
pub(crate) const RECORD_FILES: [&RecordFile; 2] = [&SYNCED, &SYNCED_HIGHLIGHTS];

/// The record file holding the line of the file `rel`, if any does.
pub(crate) fn record_file_for(rel: &RelName) -> Option<&'static RecordFile> {
    RECORD_FILES.into_iter().find(|rf| (rf.accepts)(rel))
}

/// The record file holding the lines of `kind`'s files.
pub(crate) fn record_file_of(kind: Kind) -> &'static RecordFile {
    match kind {
        Kind::File(_) => &SYNCED,
        Kind::Highlights => &SYNCED_HIGHLIGHTS,
    }
}

/// `a`'s record `rf`: `current/<key>/<name>`.
pub(crate) fn record_path(rf: &RecordFile, l: &Layout, a: &AccountId) -> PathBuf {
    l.current_copies(a).join(rf.name)
}

/// Where a damaged record `rf` of `a` is moved aside: `current/<key>/<name>.damaged`.
pub(crate) fn damaged_path(rf: &RecordFile, l: &Layout, a: &AccountId) -> PathBuf {
    l.current_copies(a).join(format!("{}.damaged", rf.name))
}

/// `a`'s record `rf`; empty when there is none, it can't be read or it is damaged.
pub(crate) fn read(fs: &dyn Fs, rf: &RecordFile, l: &Layout, a: &AccountId) -> Record {
    fs.read(&record_path(rf, l, a)).ok().and_then(|b| parse(rf, &b)).unwrap_or_default()
}

/// `a`'s records as one ([`read`] of each record file; their names never meet):
/// `synced.txt` always, as it always was read, and each other record file only when one
/// of `names` has its line there, so a run of the game files alone reads nothing more.
pub(crate) fn read_merged<'n>(fs: &dyn Fs, l: &Layout, a: &AccountId, names: impl IntoIterator<Item = &'n RelName>) -> Record {
    let names: Vec<&RelName> = names.into_iter().collect();
    RECORD_FILES
        .into_iter()
        .filter(|rf| rf.name == SYNCED.name || names.iter().any(|n| (rf.accepts)(n)))
        .flat_map(|rf| read(fs, rf, l, a))
        .collect()
}

/// `a`'s record `rf` before a run writes it: empty when there is none, an error when it
/// can't be read (only a read's `NotFound` is "none": every `Fs` says that only for a file
/// that is surely missing), and `InvalidData` when it is damaged (see [`damaged_path`]).
#[cfg(test)]
pub(crate) fn read_strict(fs: &dyn Fs, rf: &RecordFile, l: &Layout, a: &AccountId) -> io::Result<Record> {
    strict(rf, fs.read(&record_path(rf, l, a)))
}

/// [`read_strict`] of each of `rfs`, in one batch (`Fs::read_many`: on the phone one root
/// command for both record files).
pub(crate) fn read_strict_many(fs: &dyn Fs, rfs: &[&RecordFile], l: &Layout, a: &AccountId) -> Vec<io::Result<Record>> {
    let paths: Vec<PathBuf> = rfs.iter().map(|rf| record_path(rf, l, a)).collect();
    let mut read = if paths.is_empty() { Vec::new() } else { fs.read_many(&paths) }.into_iter();
    rfs.iter().map(|rf| strict(rf, read.next().unwrap_or_else(|| Err(io::Error::other("no answer"))))).collect()
}

/// The record `rf` as `read` it (see [`read_strict`]).
fn strict(rf: &RecordFile, read: io::Result<Vec<u8>>) -> io::Result<Record> {
    match read {
        Ok(b) => parse(rf, &b).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "it is not a sync record")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Record::new()),
        Err(e) => Err(e),
    }
}

/// Writes `a`'s record `rf` (atomically, as every `Fs::write`).
pub(crate) fn write(fs: &dyn Fs, rf: &RecordFile, l: &Layout, a: &AccountId, r: &Record) -> io::Result<()> {
    fs.write(&record_path(rf, l, a), format(rf, r).as_bytes())
}

/// The record `rf` in `text`; `None` if any line isn't a name `rf` accepts with its two
/// hashes, or a name has two lines. A line is read from the right, so a name may hold
/// spaces.
pub(crate) fn parse(rf: &RecordFile, text: &[u8]) -> Option<Record> {
    let text = std::str::from_utf8(text).ok()?;
    let hash = |s: &str| (s.len() == 16).then(|| u64::from_str_radix(s, 16).ok()).flatten();
    let mut r = Record::new();
    for line in text.lines().filter(|l| !l.is_empty()) {
        // From the right: a name may hold spaces, the two hashes never do.
        let mut parts = line.rsplitn(3, ' ');
        let (copy, game, name) = (parts.next()?, parts.next()?, parts.next()?);
        let name = RelName::new(name).filter(rf.accepts)?;
        let copy = if copy == "-" { None } else { Some(hash(copy)?) };
        let game = if game == "-" && rf.game_gone { None } else { Some(hash(game)?) };
        if r.insert(name, Synced { game, copy }).is_some() {
            return None;
        }
    }
    Some(r)
}

/// `r` as the file `rf` holds it: by [`Kind::order`] of the kind owning each name (a name
/// no kind owns last), then by name. Every name in `r` is one `rf` accepts.
pub(crate) fn format(rf: &RecordFile, r: &Record) -> String {
    let mut lines: Vec<(&RelName, &Synced)> = r.iter().collect();
    debug_assert!(lines.iter().all(|(n, _)| (rf.accepts)(n)), "{} holds a name it doesn't accept", rf.name);
    lines.sort_by_key(|(n, _)| (Kind::owning(n).map_or(Kind::ALL.len(), |k| k.order()), *n));
    let mut out = String::new();
    for (name, s) in lines {
        let hex = |h: Option<u64>| h.map_or_else(|| "-".to_string(), |h| format!("{h:016x}"));
        debug_assert!(s.game.is_some() || rf.game_gone, "{} can't say a game file is gone", rf.name);
        out.push_str(&format!("{name} {} {}\n", hex(s.game), hex(s.copy)));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::FileKind;

    fn rel(s: &str) -> RelName {
        RelName::new(s).unwrap_or_else(|| panic!("{s}"))
    }

    /// A Highlights file whose format is known hashes by what it holds: the game's order
    /// of keys and of each list, and its whitespace, change nothing; a list's repeats,
    /// its strings and its keys do. Pinned: the one form and its hash.
    #[test]
    fn canonical_hash_ignores_order_and_whitespace() {
        let groups = rel("Highlights/groups_hl.json");
        let a = br#"{"6":["2|Man|Talk-to","1|Guard|Attack"],"5":["x","x"]}"#;
        let b = b"{ \"5\" : [ \"x\", \"x\" ],\n  \"6\": [\"1|Guard|Attack\", \"2|Man|Talk-to\"] }\n";
        let one = br#"{"5":["x","x"],"6":["1|Guard|Attack","2|Man|Talk-to"]}"#;
        assert_eq!(crate::kind::canonical(&groups, a).as_deref(), Some(&one[..]));
        assert_eq!(sync_hash(&groups, a), content_hash(one));
        assert_eq!(format!("{:016x}", sync_hash(&groups, a)), "5c5c0ae72ce94f50");
        assert_eq!(sync_hash(&groups, b), sync_hash(&groups, a));
        assert!(same_content(&groups, a, b));
        let thl = rel("Highlights/50_50_thl.json");
        assert_eq!(sync_hash(&thl, br#"{"6":["0,3200,3200","1,3201,3202"]}"#), sync_hash(&thl, br#"{"6": ["1,3201,3202", "0,3200,3200"]}"#));
        assert_eq!(format!("{:016x}", sync_hash(&thl, br#"{"6":["1,3201,3202","0,3200,3200"]}"#)), "4cc67e2de3852833");
        // What it holds changed: a repeat dropped, a string, a key.
        for other in [&br#"{"5":["x"],"6":["1|Guard|Attack","2|Man|Talk-to"]}"#[..], br#"{"5":["x","x"],"6":["1|Guard|Attack","2|Man|Talk"]}"#, br#"{"4":["x","x"],"6":["1|Guard|Attack","2|Man|Talk-to"]}"#] {
            assert_ne!(sync_hash(&groups, other), sync_hash(&groups, a), "{}", String::from_utf8_lossy(other));
            assert!(!same_content(&groups, other, a));
        }
        // Escapes are read, and written back one way.
        assert_eq!(sync_hash(&groups, br#"{"6":["\u0061b"]}"#), sync_hash(&groups, br#"{"6":["ab"]}"#));
        assert!(same_content(&groups, br#"{"\u0036":["\u0061b"]}"#, br#"{"6":["ab"]}"#));
    }

    /// Every other file hashes as its bytes: the three game files (as `synced.txt` has
    /// always kept them), a Highlights file of no known format, and a known one that is
    /// no object of string arrays, has a key twice or isn't JSON.
    #[test]
    fn unknown_highlight_file_hashed_as_bytes() {
        let reordered = (&br#"{"6":["b","a"]}"#[..], &br#"{"6":["a","b"]}"#[..]);
        for name in ["entryswaps.dat", "entryswapsalt.dat", "preferences2.dat", "Highlights/notes.json", "Highlights/a.hl", "Highlights/a.thl", "Tst/groups_hl.json", "Tst/50_50_thl.json"] {
            let r = rel(name);
            assert_eq!(sync_hash(&r, reordered.0), content_hash(reordered.0), "{name}");
            assert!(!same_content(&r, reordered.0, reordered.1), "{name}");
            assert!(!same_content(&r, br#"{"6":[]}"#, br#"{"6": []}"#), "{name}: whitespace counts");
        }
        let groups = rel("Highlights/groups_hl.json");
        for odd in [
            &b""[..],
            b"{",
            b"[\"a\"]",
            br#"{"6":"a"}"#,
            br#"{"6":[1,2]}"#,
            br#"{"6":[["a"]]}"#,
            br#"{"6":["a"],"6":["b"]}"#,
            br#"{"6":["a"]} x"#,
            b"\xef\xbb\xbf{\"6\":[]}",
        ] {
            assert_eq!(sync_hash(&groups, odd), content_hash(odd), "{}", String::from_utf8_lossy(odd));
        }
        assert!(!same_content(&groups, br#"{"6":["a"],"6":["b"]}"#, br#"{"6":["b"],"6":["a"]}"#), "a key twice is compared as bytes");
    }

    /// The two record files share no name: `synced.txt` the three game files, the
    /// Highlights record the Highlights files; each file's line is in one of them.
    #[test]
    fn record_files_split_by_name() {
        assert_eq!(SYNCED_HIGHLIGHTS.name, "synced-highlights.txt");
        for k in FileKind::ALL {
            assert_eq!(record_file_for(&RelName::of(k)).map(|rf| rf.name), Some("synced.txt"));
            assert_eq!(record_file_of(k.into()).name, "synced.txt");
        }
        for h in ["Highlights/groups_hl.json", "Highlights/50_50_thl.json", "Highlights/a.ohl"] {
            assert_eq!(record_file_for(&rel(h)).map(|rf| rf.name), Some("synced-highlights.txt"), "{h}");
        }
        assert_eq!(record_file_of(Kind::Highlights).name, "synced-highlights.txt");
        for none in ["other.dat", "Highlights/a.bak", "Tst/x.json"] {
            assert!(record_file_for(&rel(none)).is_none(), "{none}");
        }
        assert_eq!(parse(&SYNCED_HIGHLIGHTS, b"entryswaps.dat 0000000000000001 -\n"), None, "no game file in the Highlights record");
        assert_eq!(parse(&SYNCED, b"Highlights/groups_hl.json 0000000000000001 -\n"), None, "nor a Highlights file in synced.txt");
    }

    /// Both records read as one, whichever order kind and name put their files in (a
    /// Highlights name sorts before the game files by name, after them by kind); each
    /// is written in its own file, in its own order.
    #[test]
    fn records_merge_when_kind_and_name_order_disagree() {
        use crate::fs::MemFs;
        let fs = MemFs::new();
        let l = Layout::android_default();
        let a = AccountId::fixture(crate::layout::Place::U0);
        let mut r = Record::new();
        r.insert(rel("Highlights/groups_hl.json"), Synced { game: Some(3), copy: Some(3) });
        r.insert(RelName::of(FileKind::EntrySwaps), Synced { game: Some(1), copy: None });
        r.insert(rel("Highlights/50_50_thl.json"), Synced { game: Some(4), copy: Some(5) });
        r.insert(RelName::of(FileKind::Preferences2), Synced { game: Some(2), copy: Some(2) });
        let names: Vec<RelName> = r.keys().cloned().collect();
        assert!(read_merged(&fs, &l, &a, &names).is_empty(), "no record at all");
        fs.mkdir(&l.current_copies(&a).to_string_lossy().replace('\\', "/"));
        for rf in RECORD_FILES {
            let part: Record = r.iter().filter(|(n, _)| (rf.accepts)(n)).map(|(n, s)| (n.clone(), *s)).collect();
            write(&fs, rf, &l, &a, &part).unwrap();
        }
        assert_eq!(read_merged(&fs, &l, &a, &names), r);
        // Only synced.txt for the game files alone.
        let games: Vec<RelName> = FileKind::ALL.into_iter().map(RelName::of).collect();
        assert_eq!(read_merged(&fs, &l, &a, &games).len(), 2);
        let text = |rf: &RecordFile| String::from_utf8(fs.read(&record_path(rf, &l, &a)).unwrap()).unwrap();
        assert_eq!(text(&SYNCED), "entryswaps.dat 0000000000000001 -\npreferences2.dat 0000000000000002 0000000000000002\n");
        assert_eq!(text(&SYNCED_HIGHLIGHTS), "Highlights/50_50_thl.json 0000000000000004 0000000000000005\nHighlights/groups_hl.json 0000000000000003 0000000000000003\n");
        // One record damaged: the other still reads.
        fs.put(&record_path(&SYNCED, &l, &a).to_string_lossy().replace('\\', "/"), b"damaged");
        assert_eq!(read_merged(&fs, &l, &a, &names).len(), 2);
    }

    #[test]
    fn content_hash_is_fnv1a_64() {
        assert_eq!(content_hash(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(content_hash(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(content_hash(b"foobar"), 0x8594_4171_f739_67e8);
    }

    #[test]
    fn record_round_trips() {
        let mut r = Record::new();
        r.insert(RelName::of(FileKind::Preferences2), Synced { game: Some(1), copy: None });
        r.insert(RelName::of(FileKind::EntrySwaps), Synced { game: Some(0xabc), copy: Some(u64::MAX) });
        let text = format(&SYNCED, &r);
        assert_eq!(text, "entryswaps.dat 0000000000000abc ffffffffffffffff\npreferences2.dat 0000000000000001 -\n");
        assert_eq!(parse(&SYNCED, text.as_bytes()), Some(r));
        assert_eq!(parse(&SYNCED, b""), Some(Record::new()));
    }

    /// A Highlights file may have spaces in its name (Explorer's "groups_hl - Copy.json"):
    /// its line is read from the right, as the two hashes never hold a space.
    #[test]
    fn a_name_with_spaces_round_trips() {
        let mut r = Record::new();
        r.insert(rel("Highlights/groups_hl - Copy.json"), Synced { game: Some(1), copy: Some(2) });
        r.insert(rel("Highlights/markers old.json"), Synced { game: None, copy: Some(3) });
        r.insert(rel("Highlights/groups_hl.json"), Synced { game: Some(4), copy: None });
        let text = format(&SYNCED_HIGHLIGHTS, &r);
        assert!(text.contains("Highlights/groups_hl - Copy.json 0000000000000001 0000000000000002\n"), "{text}");
        assert_eq!(parse(&SYNCED_HIGHLIGHTS, text.as_bytes()), Some(r));
    }

    /// Today's `synced.txt`, as the app has always written it: one line per file in
    /// entryswaps, entryswapsalt, preferences2 order, hashes as 16 lower-case hex digits.
    const TODAY: &str = "entryswaps.dat 0123456789abcdef fedcba9876543210\n\
                         entryswapsalt.dat 00000000000000ff -\n\
                         preferences2.dat ffffffffffffffff 0000000000000000\n";

    #[test]
    fn todays_record_reads_and_writes_as_before() {
        let r = parse(&SYNCED, TODAY.as_bytes()).expect("today's record parses");
        assert_eq!(r.len(), 3);
        assert_eq!(format(&SYNCED, &r), TODAY, "written byte for byte");
        // Lines in another order (a record written by hand) read the same, and are
        // written back in the one order.
        let shuffled: String = TODAY.lines().rev().map(|l| format!("{l}\n")).collect();
        assert_eq!(parse(&SYNCED, shuffled.as_bytes()), Some(r.clone()));
        // A blank line, and no final newline, read the same.
        assert_eq!(parse(&SYNCED, format!("\n{}", TODAY.trim_end()).as_bytes()), Some(r));
    }

    #[test]
    fn damaged_lines_spoil_the_record() {
        for bad in [
            "entryswaps.dat 0000000000000abc\n",
            "entryswaps.dat 0000000000000abc 0000000000000abc x\n",
            "other.dat 0000000000000abc 0000000000000abc\n",
            "entryswaps.dat abc 0000000000000abc\n",
            "entryswaps.dat 000000000000zzzz 0000000000000abc\n",
            "entryswaps.dat 0000000000000abc 0000000000000abc\nentryswaps.dat 0000000000000abc -\n",
        ] {
            assert_eq!(parse(&SYNCED, bad.as_bytes()), None, "{bad:?}");
        }
        assert_eq!(parse(&SYNCED, &[0xff, 0xfe]), None);
    }

    #[test]
    fn synced_names_only_the_three_files() {
        assert_eq!(SYNCED.name, "synced.txt");
        for k in FileKind::ALL {
            assert!((SYNCED.accepts)(&RelName::of(k)), "{k:?}");
        }
        for other in ["other.dat", "Tst/x.json", "Highlights/groups_hl.json", "entryswaps.dat.bak", "Tst/entryswaps.dat"] {
            assert!(!(SYNCED.accepts)(&RelName::new(other).unwrap()), "{other}");
        }
        // A record naming any other file is damaged, as it always was.
        for other in ["other.dat", "Tst/x.json"] {
            let text = format!("entryswaps.dat 0000000000000abc -\n{other} 0000000000000abc 0000000000000abc\n");
            assert_eq!(parse(&SYNCED, text.as_bytes()), None, "{other}");
        }
        // A name that is no file name at all, too.
        assert_eq!(parse(&SYNCED, b"../entryswaps.dat 0000000000000abc -\n"), None);
    }

    /// A record file of named files beside the game files, as a later kind's would be.
    const NAMED: RecordFile = RecordFile { name: "named.txt", accepts: |r| r.as_str().starts_with("Tst/") || (SYNCED.accepts)(r), about: "", game_gone: false };

    #[test]
    fn a_record_of_named_files_by_kind_then_name() {
        let text = "Tst/b.json 0000000000000002 -\n\
                    preferences2.dat 0000000000000003 0000000000000003\n\
                    Tst/a.json 0000000000000001 0000000000000001\n\
                    entryswaps.dat 0000000000000004 -\n";
        let r = parse(&NAMED, text.as_bytes()).expect("its own names parse");
        assert_eq!(r.get(&RelName::new("Tst/a.json").unwrap()), Some(&Synced { game: Some(1), copy: Some(1) }));
        assert_eq!(r.get(&RelName::new("Tst/b.json").unwrap()), Some(&Synced { game: Some(2), copy: None }));
        assert_eq!(
            format(&NAMED, &r),
            "entryswaps.dat 0000000000000004 -\n\
             preferences2.dat 0000000000000003 0000000000000003\n\
             Tst/a.json 0000000000000001 0000000000000001\n\
             Tst/b.json 0000000000000002 -\n"
        );
        assert_eq!(parse(&NAMED, b"Other/a.json 0000000000000001 -\n"), None, "a name it doesn't accept");
        assert_eq!(parse(&SYNCED, text.as_bytes()), None, "synced.txt still refuses them");
        let l = Layout::android_default();
        let a = AccountId::fixture(crate::layout::Place::U0);
        assert_eq!(record_path(&NAMED, &l, &a), l.current_copies(&a).join("named.txt"));
        assert_eq!(damaged_path(&NAMED, &l, &a), l.current_copies(&a).join("named.txt.damaged"));
    }
}
