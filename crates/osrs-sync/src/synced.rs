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
//! without a line for that file). A record that is missing, can't be read or has any
//! line it doesn't understand counts as no record: nothing is warned about. A record that
//! can't be read is never written over: a run keeps it and says so. A damaged one (read,
//! but not understood) is moved aside by the next run that records, as
//! `synced.txt.damaged`, and a fresh record is started (see `ops::record_synced`).

use crate::fs::Fs;
use crate::kind::{Kind, RelName};
use crate::layout::{AccountId, FileKind, Layout};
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
    pub kind: FileKind,
    pub side: Side,
}

/// A file whose check failed: `why` it couldn't be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unchecked {
    pub account: AccountId,
    pub kind: FileKind,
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

/// One file's line: the hashes after its last sync (`copy`: `None` when not known).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Synced {
    pub game: u64,
    pub copy: Option<u64>,
}

/// A record: each file's line, by its name in the account folder.
pub(crate) type Record = HashMap<RelName, Synced>;

/// A record file in `current/<key>/`: its `name`, and the file names its lines may have.
/// A line of any other name makes the record damaged.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RecordFile {
    pub name: &'static str,
    pub accepts: fn(&RelName) -> bool,
}

/// `synced.txt`: the lines of the three game files, and of no other name, so a version
/// that knows only these always understands it.
pub(crate) const SYNCED: RecordFile = RecordFile { name: SYNCED_FILE, accepts: |r| Kind::owning(r).is_some_and(|k| k.single().is_some()) };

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

/// `a`'s record `rf` before a run writes it: empty when there is none, an error when it
/// can't be read (only a read's `NotFound` is "none": every `Fs` says that only for a file
/// that is surely missing), and `InvalidData` when it is damaged (see [`damaged_path`]).
pub(crate) fn read_strict(fs: &dyn Fs, rf: &RecordFile, l: &Layout, a: &AccountId) -> io::Result<Record> {
    match fs.read(&record_path(rf, l, a)) {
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
/// hashes, or a name has two lines.
pub(crate) fn parse(rf: &RecordFile, text: &[u8]) -> Option<Record> {
    let text = std::str::from_utf8(text).ok()?;
    let hash = |s: &str| (s.len() == 16).then(|| u64::from_str_radix(s, 16).ok()).flatten();
    let mut r = Record::new();
    for line in text.lines().filter(|l| !l.is_empty()) {
        let mut parts = line.split(' ');
        let (name, game, copy) = (parts.next()?, parts.next()?, parts.next()?);
        if parts.next().is_some() {
            return None;
        }
        let name = RelName::new(name).filter(rf.accepts)?;
        let copy = if copy == "-" { None } else { Some(hash(copy)?) };
        if r.insert(name, Synced { game: hash(game)?, copy }).is_some() {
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
        let copy = s.copy.map_or_else(|| "-".to_string(), |c| format!("{c:016x}"));
        out.push_str(&format!("{name} {:016x} {copy}\n", s.game));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_hash_is_fnv1a_64() {
        assert_eq!(content_hash(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(content_hash(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(content_hash(b"foobar"), 0x8594_4171_f739_67e8);
    }

    #[test]
    fn record_round_trips() {
        let mut r = Record::new();
        r.insert(RelName::of(FileKind::Preferences2), Synced { game: 1, copy: None });
        r.insert(RelName::of(FileKind::EntrySwaps), Synced { game: 0xabc, copy: Some(u64::MAX) });
        let text = format(&SYNCED, &r);
        assert_eq!(text, "entryswaps.dat 0000000000000abc ffffffffffffffff\npreferences2.dat 0000000000000001 -\n");
        assert_eq!(parse(&SYNCED, text.as_bytes()), Some(r));
        assert_eq!(parse(&SYNCED, b""), Some(Record::new()));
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
    const NAMED: RecordFile = RecordFile { name: "named.txt", accepts: |r| r.as_str().starts_with("Tst/") || (SYNCED.accepts)(r) };

    #[test]
    fn a_record_of_named_files_by_kind_then_name() {
        let text = "Tst/b.json 0000000000000002 -\n\
                    preferences2.dat 0000000000000003 0000000000000003\n\
                    Tst/a.json 0000000000000001 0000000000000001\n\
                    entryswaps.dat 0000000000000004 -\n";
        let r = parse(&NAMED, text.as_bytes()).expect("its own names parse");
        assert_eq!(r.get(&RelName::new("Tst/a.json").unwrap()), Some(&Synced { game: 1, copy: Some(1) }));
        assert_eq!(r.get(&RelName::new("Tst/b.json").unwrap()), Some(&Synced { game: 2, copy: None }));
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
