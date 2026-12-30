//! Backups of an account's files, in `osrs_backups/<key>/`, one folder per backup:
//! `osrs_backups/<key>/<YYYY-MM-DD_HH-MM-SSZ>[_N]/<file name>`. A backup (a set) is
//! exactly one folder, holding the files one operation backed up under their names
//! relative to the account's folder ([`RelName`]): the game's own (`preferences2.dat`,
//! `entryswaps.dat`, `entryswapsalt.dat`) directly in it, a folder-shaped kind's files in
//! a subfolder of that kind's folder name (one level; see [`Kind`]).
//!
//! A folder's name says when the set was made, in UTC, marked with a `Z`
//! (`2026-10-25_01-30-00Z`), so the hour that comes twice when clocks go back can't make a
//! later backup sort as older. A second set in the same second gets `_2`, then `_3`, …
//! (which shouldn't happen; it guards against a future bug). A name in any other shape is
//! not a backup: the flat files of the old layout (`entryswaps_20261025_013000Z.dat`) are
//! never read, listed, pruned or deleted (Delete… too keeps them: [`own_folder`], [`set_file`]). Everything that orders or compares backups uses
//! the UTC instant; what the user sees is local time ([`shown_time`]).
//!
//! A set is written whole or not at all: its files go into a hidden temporary folder in
//! the account's folder (`.<name>.osrs-tmp`), which is then renamed to its name in one
//! step, which first marks it complete ([`SET_COMPLETE`]) and is flushed before it is
//! reported done. One left by a crash is in no listing; once it is [`STALE_TMP_AGE`] old
//! the next backup into that account finishes it when it is marked complete (its rename
//! was lost, and it may hold the only backup of a file written over after it) and
//! removes it when it is not (an interrupted set never becomes one).
//!
//! A set says what made it ([`Origin`]): an empty file `.origin-<token>` in its folder
//! ([`ORIGIN_PREFIX`]), made in the same step as its completion mark. An older set without
//! one says nothing.

use crate::fs::{Entry, EntryKind, Fs, ORIGIN_PREFIX, SET_COMPLETE, TMP_SUFFIX};
use crate::kind::{one_name, FileSet, Kind, RelName, Shape};
use crate::layout::{AccountId, FileKind, Layout};
use crate::report::log_safe;
use chrono::{DateTime, Local, NaiveDateTime, TimeZone, Utc};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// How old a set's leftover temporary folder must be before a backup settles it: a backup
/// in progress finishes (or removes its own) well within this.
pub(crate) const STALE_TMP_AGE: Duration = Duration::from_secs(10 * 60);

/// The name of the folder of a set made at `now` in round `n`: `YYYY-MM-DD_HH-MM-SSZ`,
/// the time in UTC, with `_N` for a round after the first.
fn folder_name(now: DateTime<Utc>, n: u32) -> String {
    let ts = now.format("%Y-%m-%d_%H-%M-%SZ");
    if n == 1 {
        ts.to_string()
    } else {
        format!("{ts}_{n}")
    }
}

/// What made a backup set: the operation that backed up the files it was about to write
/// over. Recorded in the set's folder as an empty file `.origin-<token>`
/// ([`ORIGIN_PREFIX`], [`Origin::token`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    /// Save (the game files, a folder's or edited copies, before they were saved over).
    Save,
    /// "Back up now".
    BackUpNow,
    /// Copy from this account (the account's files before they were copied over; the
    /// source's own edited copies before they were refreshed from its game files).
    CopyFrom(AccountId),
    /// Restore of the set made at this instant (the game files before it).
    Restore(DateTime<Utc>),
}

impl Origin {
    /// The token of the marker's name: `save`, `back-up-now`, `copy-from-<account key>`
    /// or `restore-<YYYY-MM-DD_HH-MM-SSZ>` (the restored set's time, in UTC). Only
    /// `[A-Za-z0-9_-]`, at most 64 bytes.
    pub fn token(&self) -> String {
        let t = match self {
            Origin::Save => "save".to_string(),
            Origin::BackUpNow => "back-up-now".to_string(),
            Origin::CopyFrom(a) => format!("copy-from-{}", a.key()),
            Origin::Restore(at) => format!("restore-{}", folder_name(*at, 1)),
        };
        assert!(t.len() <= 64 && t.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'), "origin token {t:?}");
        t
    }

    /// The origin `token` says ([`Origin::token`]); `None` for anything else.
    pub fn parse(token: &str) -> Option<Origin> {
        match token {
            "save" => Some(Origin::Save),
            "back-up-now" => Some(Origin::BackUpNow),
            _ => {
                if let Some(key) = token.strip_prefix("copy-from-") {
                    return AccountId::from_key(key).map(Origin::CopyFrom);
                }
                let (at, round) = parse_backup_folder(token.strip_prefix("restore-")?)?;
                (round == 1).then_some(Origin::Restore(at))
            }
        }
    }

    /// The origin a file named `name` in a set's folder records, if it is a marker whose
    /// token parses.
    fn of_marker(name: &str) -> Option<Origin> {
        Origin::parse(name.strip_prefix(ORIGIN_PREFIX)?)
    }
}

/// Whether a file named `name` is a set's origin marker (`.origin-…`), parsed or not.
fn is_origin_marker(name: &str) -> bool {
    name.starts_with(ORIGIN_PREFIX)
}

/// The hidden temporary folder a set named `folder` is written in.
fn temp_name(folder: &str) -> String {
    format!(".{folder}{TMP_SUFFIX}")
}

/// The set folder a temporary folder `name` is for, if it is one ([`temp_name`]).
fn temp_of(name: &str) -> Option<&str> {
    name.strip_prefix('.')?.strip_suffix(TMP_SUFFIX).filter(|f| parse_backup_folder(f).is_some())
}

/// What a backup folder's name says: when (a UTC instant) and its `_N` suffix (1 without
/// one). `None` unless the name is exactly `YYYY-MM-DD_HH-MM-SSZ[_N]` with N from 2, no
/// leading zero, as [`folder_name`] makes them.
pub fn parse_backup_folder(name: &str) -> Option<(DateTime<Utc>, u32)> {
    fn digits(s: &str) -> bool {
        !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
    }
    let (stamp, round) = match name.get(20..) {
        Some("") => (name, 1),
        Some(rest) => {
            let n = rest.strip_prefix('_').filter(|n| digits(n) && !n.starts_with('0'))?;
            (&name[..20], n.parse::<u32>().ok().filter(|n| *n >= 2)?)
        }
        None => return None,
    };
    // `YYYY-MM-DD_HH-MM-SSZ`: digits where the format has them, its marks elsewhere.
    let shape = "dddd-dd-dd_dd-dd-ddZ";
    let fits = stamp.len() == shape.len() && stamp.bytes().zip(shape.bytes()).all(|(c, f)| if f == b'd' { c.is_ascii_digit() } else { c == f });
    // chrono reads second 60 as a leap second; a name never has one.
    if !fits || &stamp[17..19] >= "60" {
        return None;
    }
    let naive = NaiveDateTime::parse_from_str(&stamp[..19], "%Y-%m-%d_%H-%M-%S").ok()?;
    Some((naive.and_utc(), round))
}

/// The kinds a set may hold, each with where its files are in the set's folder: every
/// [`Kind`] (tests make up their own, a folder-shaped one among them).
pub(crate) type Catalog = [(Kind, Shape)];

/// Every kind and its shape: what the app's sets hold.
pub(crate) fn catalog() -> Vec<(Kind, Shape)> {
    Kind::ALL.iter().map(|k| (*k, k.shape())).collect()
}

/// The kind of `cat` whose file `rel` is, if any.
fn owner(cat: &Catalog, rel: &RelName) -> Option<Kind> {
    cat.iter().find(|(_, s)| s.owns(rel)).map(|(k, _)| *k)
}

/// The kind of `cat` whose file an entry named `name` of a set tree is (`<sub>/<name>`
/// for one in a named subfolder, see [`Fs::list_set_tree`]), if any.
fn owner_of(cat: &Catalog, name: &str) -> Option<(Kind, RelName)> {
    let rel = RelName::new(name)?;
    owner(cat, &rel).map(|k| (k, rel))
}

/// The folders of `cat`'s folder-shaped kinds: the subfolders a set's listing looks into.
pub(crate) fn subfolders(cat: &Catalog) -> Vec<&'static str> {
    cat.iter().filter_map(|(_, s)| if let Shape::Folder { dir, .. } = s { Some(*dir) } else { None }).collect()
}

/// Whether an entry `k` of a set's folder (in a set tree) is one of `cat`'s folders.
fn is_subfolder(cat: &Catalog, k: &Entry) -> bool {
    k.kind == EntryKind::Dir && subfolders(cat).contains(&k.name.as_str())
}

/// Where an entry named `name` of a set tree (`<sub>/<name>` for one in a subfolder) is
/// in the set's folder `folder`.
pub(crate) fn tree_path(folder: &Path, name: &str) -> PathBuf {
    name.split('/').fold(folder.to_path_buf(), |p, part| p.join(part))
}

/// Whether a file named `name` in a set's folder (`<sub>/<name>` in a subfolder) is the
/// app's: a file of one of `cat`'s kinds, the set's completion mark ([`SET_COMPLETE`]) or
/// its origin marker ([`ORIGIN_PREFIX`]). Delete… removes only these from a set's folder.
pub(crate) fn set_file(cat: &Catalog, name: &str) -> bool {
    owner_of(cat, name).is_some() || name == SET_COMPLETE || is_origin_marker(name)
}

/// Whether `e` is a set's temporary folder ([`temp_name`]), all of which is the app's.
pub(crate) fn is_temp(e: &Entry) -> bool {
    e.kind == EntryKind::Dir && temp_of(&e.name).is_some()
}

/// Whether `e`, an entry directly in an account's backups folder, with its entries
/// `kids` (a set tree of `cat`'s kinds, see [`Fs::list_set_tree`]), is one of the app's
/// own folders, which Delete… empties of the app's files: a set's folder (named as a set,
/// holding a kind's file, or marked complete and holding a folder-shaped kind's folder: a
/// set of an empty kind, as [`grouped_in`] lists; or holding nothing but empty folders of
/// folder-shaped kinds: what a prune left of one; only its [`set_file`]s go) or a set's
/// temporary folder
/// ([`temp_name`]; all of it goes), either holding nothing but files and the folders of
/// `cat`'s folder-shaped kinds, those holding nothing but files. Anything else there is
/// not the app's, and is kept. With no folder-shaped kind (every set so far), any folder
/// in it keeps it.
pub(crate) fn own_folder(cat: &Catalog, e: &Entry, kids: &[Entry]) -> bool {
    let file = |k: &Entry| k.kind == EntryKind::File && owner_of(cat, &k.name).is_some();
    let marked = || kids.iter().any(|k| k.kind == EntryKind::File && k.name == SET_COMPLETE) && kids.iter().any(|k| is_subfolder(cat, k));
    // What a prune left of a set (an older version's: it never takes a kind's folder).
    let leftover = || !kids.is_empty() && kids.iter().all(|k| is_subfolder(cat, k));
    let set = || parse_backup_folder(&e.name).is_some() && (kids.iter().any(file) || marked() || leftover());
    let plain = |k: &Entry| k.kind == EntryKind::File || is_subfolder(cat, k);
    e.kind == EntryKind::Dir && kids.iter().all(plain) && (temp_of(&e.name).is_some() || set())
}

/// What a backup's path says: which file (its name in the set, a kind's), and when and
/// in which round its set was made (its folder's name, see [`parse_backup_folder`]). The
/// set's folder is the one above the file, or above the file's subfolder for a
/// folder-shaped kind's file.
pub fn parse_backup_path(p: &Path) -> Option<(Kind, RelName, DateTime<Utc>, u32)> {
    parse_backup_path_in(&catalog(), p)
}

/// [`parse_backup_path`], of `cat`'s kinds.
pub(crate) fn parse_backup_path_in(cat: &Catalog, p: &Path) -> Option<(Kind, RelName, DateTime<Utc>, u32)> {
    let parts: Vec<String> = p.components().rev().take(3).map(|c| c.as_os_str().to_str().map(str::to_string)).collect::<Option<_>>()?;
    (1..=2).find_map(|depth| {
        let folder = parts.get(depth)?;
        let rel = RelName::new(&parts[..depth].iter().rev().cloned().collect::<Vec<_>>().join("/"))?;
        let kind = owner(cat, &rel)?;
        let (at, round) = parse_backup_folder(folder)?;
        Some((kind, rel, at, round))
    })
}

/// The folder of the set holding the file `name` at `path` (the folder above it, or
/// above its subfolder), if `path` ends in `name`.
pub(crate) fn set_folder_of(path: &Path, name: &RelName) -> Option<PathBuf> {
    let mut dir = path;
    for part in name.as_str().rsplit('/') {
        if dir.file_name()?.to_str()? != part {
            return None;
        }
        dir = dir.parent()?;
    }
    Some(dir.to_path_buf())
}

/// Where a file's backup is, and whether it was made just now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Backed {
    pub path: PathBuf,
    /// `false`: the newest backup of the file already held the same bytes, so none was
    /// written and `path` is that one.
    pub made: bool,
}

/// The listing of an account's backups folder `dir`, as a set tree of `cat`'s kinds
/// ([`Fs::list_set_tree`]): none when it is surely missing; one that can't be read is an
/// error.
fn listing(fs: &dyn Fs, cat: &Catalog, dir: &Path) -> io::Result<Vec<(Entry, Vec<Entry>)>> {
    match fs.list_set_tree(dir, &subfolders(cat)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        r => r,
    }
}

/// Backs up `files` (each a file's name and the bytes it has, about to be written over)
/// into `dir`, as one set: a one-file kind's file whose newest backup in `dir` (the newest
/// set holding that name) already holds its bytes is not backed up again (that backup is
/// returned, not `made`). A folder-shaped kind goes whole or not at all (its files given
/// are all of it): when the newest set holding that kind ([`BackupSet::recorded`]) holds
/// exactly these names with these bytes, none is backed up (those are returned);
/// otherwise (a file changed, added or removed) every one is. "These bytes" is the same
/// content ([`crate::synced::same_content`]: highlights the game wrote in another order
/// are the same). The rest go into one new set (see [`write_set`]), recording `origin`.
/// In the order of `files`. Fails, with nothing made, if `dir` can't be read, a name is
/// no kind's file or given twice, or the set can't be written.
pub(crate) fn back_up(fs: &dyn Fs, dir: &Path, files: &[(RelName, &[u8])], now: DateTime<Utc>, origin: &Origin) -> io::Result<Vec<Backed>> {
    back_up_in(fs, &catalog(), dir, files, &[], now, origin)
}

/// [`back_up`], with each folder-shaped kind of `none` backed up as having no files (its
/// folder in the set, empty: a restore of the set leaves none of its files), as
/// `take_snapshot` records one: about to get its first files. The set is made for it
/// unless the newest set recording the kind holds none of its files already.
pub(crate) fn back_up_with_none(fs: &dyn Fs, dir: &Path, files: &[(RelName, &[u8])], none: &[Kind], now: DateTime<Utc>, origin: &Origin) -> io::Result<Vec<Backed>> {
    back_up_in(fs, &catalog(), dir, files, none, now, origin)
}

/// [`back_up_with_none`], of `cat`'s kinds.
fn back_up_in(fs: &dyn Fs, cat: &Catalog, dir: &Path, files: &[(RelName, &[u8])], none: &[Kind], now: DateTime<Utc>, origin: &Origin) -> io::Result<Vec<Backed>> {
    let empty: Vec<&str> = cat
        .iter()
        .filter(|(k, _)| none.contains(k))
        .filter_map(|(_, s)| match s {
            Shape::Folder { dir, .. } => Some(*dir),
            Shape::One(_) => None,
        })
        .filter(|d| files.iter().all(|(n, _)| n.as_str().split_once('/').is_none_or(|(sub, _)| sub != *d)))
        .collect();
    if files.is_empty() && empty.is_empty() {
        return Ok(Vec::new());
    }
    for (i, (name, _)) in files.iter().enumerate() {
        if owner(cat, name).is_none() || files[..i].iter().any(|f| f.0 == *name) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("not one file to back up: {name}")));
        }
    }
    let listed = listing(fs, cat, dir)?;
    let sets = grouped_in(cat, dir, listed.clone());
    // Each file's backup already there, if any (the newest of a one-file kind's file, or
    // the file of that name in the newest set holding a folder-shaped kind, when it holds
    // as many files of it): all read in one batch, and one that can't be read is no copy.
    let mut checks: Vec<(PathBuf, &RelName, &[u8])> = Vec::new();
    for (name, data) in files {
        let Some((kind, shape)) = cat.iter().find(|(_, s)| s.owns(name)) else { continue };
        let path = match shape {
            Shape::One(_) => sets.iter().find_map(|s| s.files.iter().find(|f| f.name == *name).map(|f| f.path.clone())),
            Shape::Folder { .. } => sets
                .iter()
                .find(|s| s.recorded.contains(kind))
                .filter(|s| s.files.iter().filter(|f| f.kind == *kind).count() == files.iter().filter(|(n, _)| shape.owns(n)).count())
                .and_then(|s| s.files.iter().find(|f| f.kind == *kind && f.name == *name).map(|f| f.path.clone())),
        };
        checks.extend(path.map(|p| (p, name, *data)));
    }
    let same_at: std::collections::HashSet<PathBuf> = checks.iter().zip(same_in_one_batch(fs, &checks)).filter(|(_, s)| *s).map(|(c, _)| c.0.clone()).collect();
    let same = |p: &Path, _: &RelName, _: &[u8]| same_at.contains(p);
    let mut out: Vec<Option<Backed>> = vec![None; files.len()];
    for (i, (name, data)) in files.iter().enumerate() {
        let Some((kind, shape)) = cat.iter().find(|(_, s)| s.owns(name)) else { continue };
        if let Shape::One(_) = shape {
            // A one-file kind: the newest backup of this file.
            let newest = sets.iter().find_map(|s| s.files.iter().find(|f| f.name == *name).map(|f| f.path.clone()));
            out[i] = newest.filter(|p| same(p, name, data)).map(|path| Backed { path, made: false });
        } else if files[..i].iter().all(|(n, _)| !shape.owns(n)) {
            // A folder-shaped kind, whole: the newest set holding it, if it holds exactly
            // these files with these bytes.
            let given: Vec<usize> = (i..files.len()).filter(|&j| shape.owns(&files[j].0)).collect();
            let Some(newest) = sets.iter().find(|s| s.recorded.contains(kind)) else { continue };
            let held: Vec<&BackupFile> = newest.files.iter().filter(|f| f.kind == *kind).collect();
            let found: Option<Vec<PathBuf>> = given.iter().map(|&j| held.iter().find(|f| f.name == files[j].0 && same(&f.path, &files[j].0, files[j].1)).map(|f| f.path.clone())).collect();
            if let Some(paths) = found.filter(|_| held.len() == given.len()) {
                for (j, path) in given.into_iter().zip(paths) {
                    out[j] = Some(Backed { path, made: false });
                }
            }
        }
    }
    let new: Vec<(RelName, &[u8])> = files.iter().zip(&out).filter(|(_, b)| b.is_none()).map(|((n, d), _)| (n.clone(), *d)).collect();
    // A kind backed up as none needs a set unless the newest recording it has none.
    let none_held = |sub: &str| {
        let Some((kind, _)) = cat.iter().find(|(_, s)| matches!(s, Shape::Folder { dir, .. } if *dir == sub)) else { return true };
        sets.iter().find(|s| s.recorded.contains(kind)).is_some_and(|s| s.files.iter().all(|f| f.kind != *kind))
    };
    let made = if new.is_empty() && empty.iter().all(|d| none_held(d)) { None } else { Some(write_set(fs, cat, dir, &listed, &new, &empty, now, origin)?) };
    Ok(out
        .into_iter()
        .zip(files)
        .map(|(b, (name, _))| b.unwrap_or_else(|| Backed { path: name.path_in(made.as_deref().unwrap_or(dir)), made: true }))
        .collect())
}

/// The files of `shape` in folder `base` and their bytes: a missing one (or folder) is
/// none. A file one read each, as ever: a [`Shape::One`] is read straight away (missing
/// when the read says so), a folder listed first ([`crate::kind::read_set`]).
pub fn read_kind(fs: &dyn Fs, shape: &Shape, base: &Path) -> io::Result<FileSet> {
    match shape {
        Shape::One(name) => {
            let rel = one_name(name)?;
            match fs.read(&rel.path_in(base)) {
                Ok(d) => Ok(FileSet::from([(rel, d)])),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(FileSet::new()),
                Err(e) => Err(e),
            }
        }
        Shape::Folder { .. } => crate::kind::read_set(fs, shape, base),
    }
}

/// Backs up every file of every kind the folder `base` holds (a missing one is left out)
/// into `dir` as one set, recording `origin`. A folder-shaped kind with no files (its
/// folder missing or empty) gets its folder in the set, empty: the set records it as
/// having none. No set is made when the newest set in `dir` records the same kinds and
/// holds the same files (the same names, the same content by
/// [`crate::synced::same_content`], in any order): that set's files are returned, not
/// `made` (and it keeps its own origin). Empty, with no set, when `base` holds none of
/// the files. A file that can't be read (other than missing), a backups folder that
/// can't be read, or a set that can't be written is an error, and nothing of the set is
/// left: the caller then writes nothing to the game. In kind order, then by name.
pub(crate) fn take_snapshot(fs: &dyn Fs, base: &Path, dir: &Path, now: DateTime<Utc>, origin: &Origin) -> io::Result<Vec<Backed>> {
    take_snapshot_in(fs, &catalog(), base, dir, now, origin)
}

/// [`take_snapshot`], of `cat`'s kinds.
fn take_snapshot_in(fs: &dyn Fs, cat: &Catalog, base: &Path, dir: &Path, now: DateTime<Utc>, origin: &Origin) -> io::Result<Vec<Backed>> {
    let mut files: Vec<(RelName, Vec<u8>)> = Vec::new();
    // The kinds the set records: each kind with a file, and every folder-shaped one (its
    // folder in the set, empty when it has none).
    let mut recorded: Vec<Kind> = Vec::new();
    let mut empty: Vec<&str> = Vec::new();
    for (kind, shape) in cat {
        let set = read_kind(fs, shape, base)?;
        match shape {
            Shape::Folder { dir, .. } if set.is_empty() => empty.push(dir),
            _ => {}
        }
        if !set.is_empty() || matches!(shape, Shape::Folder { .. }) {
            recorded.push(*kind);
        }
        files.extend(set);
    }
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let listed = listing(fs, cat, dir)?;
    // The newest set, if it records the same kinds and holds exactly these files (the
    // same content, `same_content`): one that can't be read is no copy.
    if let Some(set) = grouped_in(cat, dir, listed.clone()).into_iter().next() {
        let held: std::collections::BTreeMap<&RelName, &Path> = set.files.iter().map(|f| (&f.name, f.path.as_path())).collect();
        let checks: Option<Vec<(PathBuf, &RelName, &[u8])>> = files.iter().map(|(name, data)| held.get(name).map(|p| (p.to_path_buf(), name, data.as_slice()))).collect();
        // Both in `cat`'s order.
        let same = set.recorded == recorded && held.len() == files.len() && checks.is_some_and(|c| same_in_one_batch(fs, &c).into_iter().all(|s| s));
        if same {
            return Ok(files.iter().map(|(name, _)| Backed { path: held[name].to_path_buf(), made: false }).collect());
        }
    }
    let new: Vec<(RelName, &[u8])> = files.iter().map(|(n, d)| (n.clone(), d.as_slice())).collect();
    let folder = write_set(fs, cat, dir, &listed, &new, &empty, now, origin)?;
    Ok(files.iter().map(|(n, _)| Backed { path: n.path_in(&folder), made: true }).collect())
}

/// For each `(path, name, data)`, whether the file at `path` holds the same content as
/// `data` ([`crate::synced::same_content`] of `name`), all read in one batch
/// ([`Fs::read_many`]: on the phone one root command). One that can't be read, or that the
/// batch doesn't answer for, is not the same.
fn same_in_one_batch(fs: &dyn Fs, checks: &[(PathBuf, &RelName, &[u8])]) -> Vec<bool> {
    if checks.is_empty() {
        return Vec::new();
    }
    let paths: Vec<PathBuf> = checks.iter().map(|c| c.0.clone()).collect();
    let mut read = fs.read_many(&paths).into_iter();
    checks.iter().map(|(_, name, data)| read.next().is_some_and(|r| r.is_ok_and(|d| crate::synced::same_content(name, &d, data)))).collect()
}

/// How many names `write_set` tries in one second before it gives up (a guard: the
/// second's names are `_2`, `_3`, … and a clash shouldn't happen at all).
const MAX_ROUNDS: u32 = 1000;

/// Writes `files` as one new set in `dir`, whose listing is `listed`, and returns its
/// folder: named for `now` in the first round whose name (and temporary name) nothing in
/// `dir` has, never over anything. The set claims its hidden temporary folder
/// ([`Fs::create_dir`], which fails when anything is there: another writer's is never
/// shared, and the next round is tried), writes its files into it (one batch), then renames it to
/// the set's name in one step ([`Fs::rename_dir`], which also records `origin`), so a
/// set is whole or not there. A name in a subfolder (a folder-shaped kind's file) has
/// that subfolder made in the temporary folder first ([`Fs::create_dir`]), and so is
/// each folder in `empty` (a folder-shaped kind with no files: the set records it as
/// having none). On a
/// failure what was written is removed (best effort; a write that failed after its file
/// landed, as a root write timing out after its rename, included), then the subfolders
/// it made, and the error returned. Before, a temporary folder a crash left in `dir` is
/// finished or removed once it is [`STALE_TMP_AGE`] old ([`settle_stale_temps`], of
/// `cat`'s kinds).
#[allow(clippy::too_many_arguments)]
fn write_set(fs: &dyn Fs, cat: &Catalog, dir: &Path, listed: &[(Entry, Vec<Entry>)], files: &[(RelName, &[u8])], empty: &[&str], now: DateTime<Utc>, origin: &Origin) -> io::Result<PathBuf> {
    let mut taken: std::collections::HashSet<String> = listed.iter().map(|(e, _)| e.name.clone()).collect();
    taken.extend(settle_stale_temps(fs, cat, dir, listed, &taken, now.into()));
    if listed.is_empty() {
        // No listing: the account's folder may be missing (its first backup).
        fs.create_dir_all(dir)?;
    }
    // The kinds' folders the set holds, made with its temporary folder in one step.
    let mut subs: Vec<&str> = empty.to_vec();
    for (rel, _) in files {
        if let Some((sub, _)) = rel.as_str().split_once('/') {
            if !subs.contains(&sub) {
                subs.push(sub);
            }
        }
    }
    let mut round = 1;
    let (name, temp) = loop {
        let name = (round..=MAX_ROUNDS).find(|n| !taken.contains(&folder_name(now, *n)) && !taken.contains(&temp_name(&folder_name(now, *n))));
        let Some(n) = name else {
            return Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("no free backup name for {} in {}", folder_name(now, 1), dir.display())));
        };
        let name = folder_name(now, n);
        let temp = dir.join(temp_name(&name));
        match fs.create_dir_with(&temp, &subs) {
            Ok(()) => break (name, temp),
            // Another writer has it: the next round.
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                taken.insert(temp_name(&name));
                round = n + 1;
            }
            Err(e) => return Err(e),
        }
    };
    let folder = dir.join(&name);
    // Its files in one batch (on the phone one root command per chunk of many).
    let batch: Vec<(PathBuf, &[u8])> = files.iter().map(|(rel, data)| (rel.path_in(&temp), *data)).collect();
    let mut written: Vec<PathBuf> = batch.iter().map(|(p, _)| p.clone()).collect();
    let mut made: Vec<PathBuf> = subs.iter().map(|s| temp.join(s)).collect();
    let mut result = fs.write_many(&batch).into_iter().find(Result::is_err).unwrap_or(Ok(()));
    let token = origin.token();
    if result.is_ok() {
        result = fs.rename_dir(&temp, &folder, Some(&token));
    }
    if let Err(e) = result {
        // A set is whole or not there: what this one wrote goes (its completion and origin
        // marks too, after a rename refused), then its folder. (After a rename that landed
        // and then failed, neither is there any more: the set stays whole under its name,
        // an extra backup.)
        written.push(temp.join(SET_COMPLETE));
        written.push(temp.join(format!("{ORIGIN_PREFIX}{token}")));
        fs.remove_files(&written);
        made.push(temp);
        fs.remove_empty_dirs(&made);
        return Err(e);
    }
    Ok(folder)
}

/// Settles, in `dir` (listed as `listed`, with the names in `taken`), each temporary
/// folder of a set a crash left there ([`temp_name`]) last modified at least
/// [`STALE_TMP_AGE`] before `now`. One marked complete ([`SET_COMPLETE`], put there in
/// the rename's own step, after every file of the set) is finished: the rename was lost
/// (its flush failed, then the power), and it may hold the only backup of a game file
/// written over after it, so its other plain files (half written) are removed and it is
/// renamed to its set's name, in the first round nothing has; its origin marker, written
/// in the same step as the mark, stays (none is added). One without the mark was
/// interrupted, some of its files written or none: removed (its plain files, then the
/// folder), never a set. One whose age can't be told is kept, and so is anything that
/// can't be renamed or removed. Returns the names it gave. Only logged: they are in no
/// listing the user sees until finished. The files in the folders of `cat`'s
/// folder-shaped kinds (in `listed` as `<sub>/<name>`) count as its own, and those
/// folders go with an interrupted one.
fn settle_stale_temps(fs: &dyn Fs, cat: &Catalog, dir: &Path, listed: &[(Entry, Vec<Entry>)], taken: &std::collections::HashSet<String>, now: SystemTime) -> Vec<String> {
    let mut given: Vec<String> = Vec::new();
    for (e, kids) in listed {
        let Some((at, _)) = (if e.kind == EntryKind::Dir { temp_of(&e.name).and_then(parse_backup_folder) } else { None }) else { continue };
        let path = dir.join(&e.name);
        let stale = match fs.info(&path) {
            Ok(Some(info)) => info.modified.and_then(|t| now.duration_since(t).ok()).is_some_and(|age| age >= STALE_TMP_AGE),
            _ => false,
        };
        if !stale {
            continue;
        }
        let plain = |k: &&Entry| k.kind == EntryKind::File;
        let complete = kids.iter().filter(plain).any(|k| k.name == SET_COMPLETE);
        let kept = |k: &&Entry| complete && set_file(cat, &k.name);
        let rest: Vec<PathBuf> = kids.iter().filter(plain).filter(|k| !kept(k)).map(|k| tree_path(&path, &k.name)).collect();
        fs.remove_files(&rest);
        let shown = |p: &Path| log_safe(&p.display().to_string());
        if complete {
            let free = (1..=MAX_ROUNDS).map(|n| folder_name(at, n)).find(|f| !taken.contains(f) && !given.contains(f));
            let Some(name) = free else { continue };
            match fs.rename_dir(&path, &dir.join(&name), None) {
                Ok(()) => {
                    log::info!("finished the leftover backup folder {} as {name}", shown(&path));
                    given.push(name);
                }
                Err(e) => log::warn!("could not finish the leftover backup folder {}: {}", shown(&path), log_safe(&e.to_string())),
            }
        } else {
            let mut empty: Vec<PathBuf> = kids.iter().filter(|k| is_subfolder(cat, k)).map(|k| path.join(&k.name)).collect();
            empty.push(path.clone());
            match fs.remove_empty_dirs(&empty).pop() {
                Some(Ok(())) => log::info!("removed the leftover temporary folder {}", shown(&path)),
                Some(Err(e)) => log::warn!("could not remove the leftover temporary folder {}: {}", shown(&path), log_safe(&e.to_string())),
                None => {}
            }
        }
    }
    given
}

/// How a backup's time is shown: in the device's local time, "2026-12-07 18:52:04".
pub fn shown_time(at: DateTime<Utc>) -> String {
    #[cfg(test)]
    if test_zone::on() {
        return shown_time_in(at, &test_zone::Cet2026);
    }
    shown_time_in(at, &Local)
}

/// [`shown_time`] in zone `tz`.
pub fn shown_time_in<Tz: TimeZone>(at: DateTime<Utc>, tz: &Tz) -> String
where
    Tz::Offset: std::fmt::Display,
{
    at.with_timezone(tz).format("%Y-%m-%d %H:%M:%S").to_string()
}

/// One file of a backup set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupFile {
    /// The kind it is a file of.
    pub kind: Kind,
    /// Its name in the set, as in the account's folder.
    pub name: RelName,
    /// Where it is.
    pub path: PathBuf,
    /// Its size in bytes.
    pub size: u64,
}

/// One backup: a set's folder and the files in it, made in one go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupSet {
    /// When, as a UTC instant ([`shown_time`] shows it in local time).
    pub at: DateTime<Utc>,
    /// The folder's `_N` suffix: 1 for none. Two sets in the same second make rounds 1
    /// and 2.
    pub round: u32,
    /// The set's folder.
    pub dir: PathBuf,
    /// What made it, from its origin marker ([`Origin`]); `None` for a set without one
    /// (an older set) or whose marker doesn't parse.
    pub origin: Option<Origin>,
    /// The names of its origin markers (`.origin-…`), parsed or not: they go with it.
    pub markers: Vec<String>,
    /// Its files, in kind order ([`Kind::order`]), then by name.
    pub files: Vec<BackupFile>,
    /// The kinds it holds completely, in kind order: each one-file kind whose file is in
    /// it, and each folder-shaped kind whose folder is in it (in a set marked complete or
    /// holding a one-file kind's file: see [`recorded_in`]). A set holds all of a
    /// folder-shaped kind's files as they were, or none of them ([`back_up`] never backs
    /// up part of one), so restoring the kind from it gives back exactly that folder (an
    /// empty folder: the kind had no files). A set without the kind's folder (made before
    /// the kind was carried) doesn't record it: it was not backed up.
    pub recorded: Vec<Kind>,
}

impl BackupSet {
    /// This set narrowed to `files` (some of its own, or backups of other sets: a restore
    /// point), its kinds recorded again: each one-file kind with a file in `files`, and
    /// each folder-shaped kind this set records whose files here, at least one, are all
    /// in `files` and are the only ones of the kind there. A part of a folder kind, the
    /// kind with no files, or a file of it from another set records nothing of it, so
    /// restoring the narrowed set never removes a file of that kind.
    pub fn with_files(&self, files: Vec<BackupFile>) -> BackupSet {
        let own = |k: Kind| self.files.iter().filter(move |f| f.kind == k);
        let given = |k: Kind| files.iter().filter(move |f| f.kind == k);
        let mut recorded: Vec<Kind> = files.iter().map(|f| f.kind).chain(self.recorded.iter().copied()).collect();
        recorded.sort_by_key(Kind::order);
        recorded.dedup();
        recorded.retain(|k| match k.single() {
            Some(_) => given(*k).next().is_some(),
            None => self.recorded.contains(k) && own(*k).next().is_some() && own(*k).count() == given(*k).count() && own(*k).all(|f| given(*k).any(|g| g == f)),
        });
        BackupSet { files, recorded, ..self.clone() }
    }
}

/// `a`'s backups in `osrs_backups/<key>/`, newest first: each folder whose name
/// [`parse_backup_folder`] understands, with the plain files in it named as a kind's
/// file (in a kind's folder for a folder-shaped kind). Anything else is left out (a
/// folder holding none of them, other names, the old flat files). One listing
/// ([`Fs::list_set_tree`]), however many backups. Lenient on purpose: a folder that is
/// missing or can't be listed in full lists none, and offering fewer backups loses
/// nothing. A set recording no kind (what an older version's prune left: part of a folder
/// kind, nothing to restore) is not listed; a prune still takes it.
pub fn list_backups(fs: &dyn Fs, l: &Layout, a: &AccountId) -> Vec<BackupSet> {
    let dir = l.backup_dir_for(a);
    let cat = catalog();
    pickable(grouped_in(&cat, &dir, fs.list_set_tree(&dir, &subfolders(&cat)).unwrap_or_default()))
}

/// The sets of `sets` a backup can be picked from: each recording a kind.
fn pickable(sets: Vec<BackupSet>) -> Vec<BackupSet> {
    sets.into_iter().filter(|s| !s.recorded.is_empty()).collect()
}

/// [`list_backups`], strict: a folder that is missing has none, but one that can't be
/// listed is an error ("Could not read the backups in <folder>: <why>"), never "no
/// backups". For what the user picks a backup from.
pub fn list_backups_strict(fs: &dyn Fs, l: &Layout, a: &AccountId) -> Result<Vec<BackupSet>, String> {
    let dir = l.backup_dir_for(a);
    let cat = catalog();
    match listing(fs, &cat, &dir) {
        Ok(entries) => Ok(pickable(grouped_in(&cat, &dir, entries))),
        Err(e) => Err(format!("Could not read the backups in {}: {}", dir.display(), crate::report::why(&e))),
    }
}

/// The sets in `listed`, the listing of `dir` (see [`list_backups`]), newest first.
pub(crate) fn grouped(dir: &Path, listed: Vec<(Entry, Vec<Entry>)>) -> Vec<BackupSet> {
    grouped_in(&catalog(), dir, listed)
}

/// The kinds of `cat` a set holding `files`, and the folders `dirs`, records (see
/// [`BackupSet::recorded`]), in `cat`'s order: each one-file kind with a file there, and
/// each folder-shaped kind whose folder is there when the set is `complete` (marked so,
/// [`SET_COMPLETE`]) or holds a one-file kind's file. A prune removes a set's mark and
/// its game files before a folder kind's files, and an older version never removes
/// those, so a set left half pruned never records a kind it holds only part of.
fn recorded_in<'a>(cat: &Catalog, files: &[BackupFile], dirs: impl Iterator<Item = &'a str>, complete: bool) -> Vec<Kind> {
    let dirs: Vec<&str> = dirs.collect();
    let whole = complete || files.iter().any(|f| cat.iter().any(|(k, s)| *k == f.kind && matches!(s, Shape::One(_))));
    cat.iter()
        .filter(|(k, s)| match s {
            Shape::One(_) => files.iter().any(|f| f.kind == *k),
            Shape::Folder { dir, .. } => whole && dirs.contains(dir),
        })
        .map(|(k, _)| *k)
        .collect()
}

/// [`grouped`], of `cat`'s kinds (`listed` a set tree of them, see [`Fs::list_set_tree`]).
/// A set holding no file of a kind is listed only when it is marked complete and records
/// a kind (an empty folder kind's folder): what a prune left of one is no set.
pub(crate) fn grouped_in(cat: &Catalog, dir: &Path, listed: Vec<(Entry, Vec<Entry>)>) -> Vec<BackupSet> {
    let order = |k: &Kind| cat.iter().position(|(x, _)| x == k);
    let mut sets: Vec<BackupSet> = listed
        .into_iter()
        .filter(|(e, _)| e.kind == EntryKind::Dir)
        .filter_map(|(e, kids)| {
            let (at, round) = parse_backup_folder(&e.name)?;
            let folder = dir.join(&e.name);
            let top = |k: &&Entry| k.kind == EntryKind::File && !k.name.contains('/');
            let mut files: Vec<BackupFile> = kids
                .iter()
                .filter(|k| k.kind == EntryKind::File)
                .filter_map(|k| owner_of(cat, &k.name).map(|(kind, name)| BackupFile { kind, path: name.path_in(&folder), name, size: k.size }))
                .collect();
            files.sort_by(|a, b| (order(&a.kind), &a.name).cmp(&(order(&b.kind), &b.name)));
            let complete = kids.iter().filter(top).any(|k| k.name == SET_COMPLETE);
            let recorded = recorded_in(cat, &files, kids.iter().filter(|k| k.kind == EntryKind::Dir).map(|k| k.name.as_str()), complete);
            let origin = kids.iter().filter(top).find_map(|k| Origin::of_marker(&k.name));
            let markers = kids.iter().filter(top).filter(|k| is_origin_marker(&k.name)).map(|k| k.name.clone()).collect();
            let listed = !files.is_empty() || (complete && !recorded.is_empty());
            listed.then_some(BackupSet { at, round, dir: folder, origin, markers, files, recorded })
        })
        .collect();
    sets.sort_by_key(|s| std::cmp::Reverse((s.at, s.round)));
    sets
}

/// When `a`'s newest backup was made: the newest instant a backup folder's name in
/// `osrs_backups/<key>/` says; `None` without one. Names only (one `list_dir`, nothing
/// inside a folder looked at: every refresh asks, P3-3), so an empty folder named like a
/// backup would count: this only fills a card's line.
pub fn last_backup_at(fs: &dyn Fs, l: &Layout, a: &AccountId) -> Option<DateTime<Utc>> {
    let names = fs.list_dir(&l.backup_dir_for(a)).unwrap_or_default();
    names.iter().filter_map(|n| parse_backup_folder(n)).map(|p| p.0).max()
}

/// `a`'s backups of its `kind` file, newest first: plain files only, in one listing.
/// Lenient like [`list_backups`].
#[cfg(test)]
pub fn backups_newest_first(fs: &dyn Fs, l: &Layout, a: &AccountId, kind: FileKind) -> Vec<PathBuf> {
    let name = RelName::of(kind);
    list_backups(fs, l, a).into_iter().filter_map(|s| s.files.into_iter().find(|f| f.name == name).map(|f| f.path)).collect()
}

/// The backups of game file `kind` in `dir`, newest first: that file in each set that
/// holds it (a set without it is left out). One listing ([`Fs::list_set_tree`]); a
/// missing or unreadable folder has none.
pub(crate) fn newest_first(fs: &dyn Fs, dir: &Path, kind: FileKind) -> Vec<PathBuf> {
    let (cat, name) = (catalog(), RelName::of(kind));
    let listed = fs.list_set_tree(dir, &subfolders(&cat)).unwrap_or_default();
    grouped_in(&cat, dir, listed).into_iter().filter_map(|s| s.files.into_iter().find(|f| f.name == name).map(|f| f.path)).collect()
}

/// A zone for tests, so that they don't depend on the machine's: Central European
/// Time in 2026, +01:00, with summer time (+02:00) from 29 March 01:00 UTC to 25 October
/// 01:00 UTC. On 25 October 02:00 to 03:00 local comes twice; on 29 March it never comes.
#[cfg(test)]
pub(crate) mod test_zone {
    // Clippy 1.100 false positive on the `thread_local!` below, whose initializer is
    // already `const { … }` (lint attributes on the macro call are ignored).
    #![allow(clippy::missing_const_for_thread_local)]
    use chrono::{Duration, FixedOffset, LocalResult, NaiveDate, NaiveDateTime, TimeZone};
    use std::cell::Cell;

    #[derive(Debug, Clone, Copy)]
    pub struct Cet2026;

    fn utc(m: u32, d: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, m, d).unwrap().and_hms_opt(1, 0, 0).unwrap()
    }

    fn hours(h: i32) -> FixedOffset {
        FixedOffset::east_opt(h * 3600).unwrap()
    }

    impl TimeZone for Cet2026 {
        type Offset = FixedOffset;
        fn from_offset(_: &FixedOffset) -> Self {
            Cet2026
        }
        fn offset_from_local_date(&self, local: &NaiveDate) -> LocalResult<FixedOffset> {
            self.offset_from_local_datetime(&local.and_hms_opt(0, 0, 0).unwrap())
        }
        fn offset_from_local_datetime(&self, local: &NaiveDateTime) -> LocalResult<FixedOffset> {
            // Each offset that maps back to itself; summer time's (the earlier instant) first.
            let fits: Vec<FixedOffset> = [hours(2), hours(1)]
                .into_iter()
                .filter(|o| self.offset_from_utc_datetime(&(*local - Duration::seconds(o.local_minus_utc().into()))) == *o)
                .collect();
            match fits[..] {
                [o] => LocalResult::Single(o),
                [a, b] => LocalResult::Ambiguous(a, b),
                _ => LocalResult::None,
            }
        }
        fn offset_from_utc_date(&self, utc: &NaiveDate) -> FixedOffset {
            self.offset_from_utc_datetime(&utc.and_hms_opt(0, 0, 0).unwrap())
        }
        fn offset_from_utc_datetime(&self, at: &NaiveDateTime) -> FixedOffset {
            if (utc(3, 29)..utc(10, 25)).contains(at) {
                hours(2)
            } else {
                hours(1)
            }
        }
    }

    thread_local! {
        static ON: Cell<bool> = const { Cell::new(false) };
    }

    /// Runs `f` with times shown in [`Cet2026`] instead of the device's zone (on this
    /// thread: each test has its own).
    pub fn in_cet<R>(f: impl FnOnce() -> R) -> R {
        ON.set(true);
        let r = f();
        ON.set(false);
        r
    }

    /// Whether [`in_cet`] is running.
    pub fn on() -> bool {
        ON.get()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::MemFs;
    use chrono::NaiveDate;

    fn norm(p: &Path) -> String {
        p.to_string_lossy().replace('\\', "/")
    }

    fn now() -> DateTime<Utc> {
        NaiveDate::from_ymd_opt(2026, 12, 2).unwrap().and_hms_opt(19, 54, 32).unwrap().and_utc()
    }

    /// `/game` holding every game file, each `data` followed by its kind's index.
    fn game(fs: &MemFs, data: &str) {
        for (i, k) in FileKind::ALL.iter().enumerate() {
            fs.put(&format!("/game/{}", k.file_name()), format!("{data}{i}").as_bytes());
        }
    }

    fn snap(fs: &dyn Fs, at: DateTime<Utc>) -> Vec<String> {
        take_snapshot(fs, "/game".as_ref(), "/bk".as_ref(), at, &Origin::Save).unwrap().iter().map(|b| norm(&b.path)).collect()
    }

    /// Everything under `/bk/`, files and folders, sorted.
    fn under_bk(fs: &MemFs) -> Vec<String> {
        let mut out: Vec<String> = fs.paths().into_iter().filter(|p| p.starts_with("/bk/")).collect();
        for e in fs.list_dir("/bk".as_ref()).unwrap_or_default() {
            if fs.is_dir(&Path::new("/bk").join(&e)).unwrap() {
                out.push(format!("/bk/{e}/"));
            }
        }
        out.sort();
        out
    }

    /// A set is one folder named for its second in UTC (`YYYY-MM-DD_HH-MM-SSZ`), its files
    /// keeping the game's names; another set in the same second gets `_2`, then `_3`.
    #[test]
    fn a_set_is_one_folder_named_for_its_second() {
        let fs = MemFs::new();
        let mut made = Vec::new();
        for d in ["x", "y", "z"] {
            game(&fs, d);
            made.push(snap(&fs, now()));
        }
        let names = |f: &str| FileKind::ALL.iter().map(|k| format!("/bk/{f}/{}", k.file_name())).collect::<Vec<_>>();
        assert_eq!(made, [names("2026-12-02_19-54-32Z"), names("2026-12-02_19-54-32Z_2"), names("2026-12-02_19-54-32Z_3")]);
        let i = FileKind::ALL.iter().position(|k| *k == FileKind::EntrySwaps).unwrap();
        assert_eq!(fs.get("/bk/2026-12-02_19-54-32Z_2/entryswaps.dat").unwrap(), format!("y{i}").as_bytes());
        assert_eq!(folder_name(now() + chrono::Duration::milliseconds(900), 1), "2026-12-02_19-54-32Z", "no sub-second part");
    }

    #[test]
    fn folder_names_parse_back_and_nothing_else_does() {
        let t = NaiveDate::from_ymd_opt(2026, 10, 25).unwrap().and_hms_opt(1, 30, 7).unwrap().and_utc();
        for n in 1..=12 {
            assert_eq!(parse_backup_folder(&folder_name(t, n)), Some((t, n)), "{}", folder_name(t, n));
        }
        assert_eq!(parse_backup_folder("2026-12-18_18-15-47Z"), Some((NaiveDate::from_ymd_opt(2026, 12, 18).unwrap().and_hms_opt(18, 15, 47).unwrap().and_utc(), 1)));
        for bad in [
            "entryswaps_20261207_185204Z.dat",
            "entryswaps_20261207_185204Z",
            "2026-12-07_18-52-04",
            "2026-12-07_18-52-04z",
            "2026-12-07_18-52-04ZZ",
            "2026-12-07 18-52-04Z",
            "2026-12-07_18:52:04Z",
            "2026-12-07_18-52-04.123Z",
            "2026-12-07_18-52-04Z_1",
            "2026-12-07_18-52-04Z_0",
            "2026-12-07_18-52-04Z_02",
            "2026-12-07_18-52-04Z_",
            "2026-12-07_18-52-04Z_2_2",
            "2026-12-07_18-52-04Z (2)",
            "2026-12-07_18-52-60Z",
            "2026-13-07_18-52-04Z",
            "2026-12-7_18-52-04Z",
            ".2026-12-07_18-52-04Z.osrs-tmp",
            "",
        ] {
            assert_eq!(parse_backup_folder(bad), None, "{bad}");
        }
        let p = Path::new("/bk/2026-12-07_18-52-04Z_3/entryswapsalt.dat");
        assert_eq!(parse_backup_path(p).map(|b| (b.0, b.3)), Some((FileKind::EntrySwapsAlt.into(), 3)));
        assert_eq!(parse_backup_path(Path::new("/bk/2026-12-07_18-52-04Z/notes.dat")), None);
        assert_eq!(parse_backup_path(Path::new("/bk/entryswaps_20261207_185204Z.dat")), None, "the old flat layout");
    }

    /// The set's files are written in a hidden temporary folder, renamed to the set's
    /// name in one step: none is left beside it, and the account's folder is made.
    #[test]
    fn a_set_is_written_in_a_temporary_folder_then_renamed() {
        let mem = MemFs::new();
        game(&mem, "x");
        let fs = crate::fs::counting::Counting::new(mem);
        snap(&fs, now());
        assert_eq!(fs.of("rename_dir"), 1, "{:?}", fs.calls());
        assert_eq!(fs.of("list_set_tree"), 1, "{:?}", fs.calls());
        assert_eq!((fs.of("write_many"), fs.of("write")), (1, 0), "its three files in one batch: {:?}", fs.calls());
        assert_eq!(fs.inner.list_dir("/bk".as_ref()).unwrap(), ["2026-12-02_19-54-32Z"]);
        assert_eq!(fs.inner.get(&format!("/bk/2026-12-02_19-54-32Z/{SET_COMPLETE}")).unwrap(), b"", "marked complete");
        assert_eq!(list_backups_in(&fs, "/bk".as_ref())[0].files.len(), 3, "the mark is no file of the set");
    }

    /// A set that fails partway leaves nothing: not its folder, not its temporary one.
    #[test]
    fn a_set_that_fails_partway_leaves_nothing() {
        let fs = MemFs::new();
        game(&fs, "x");
        fs.put("/bk/2026-12-01_10-00-00Z/entryswaps.dat", b"old");
        fs.fail_writes_under(&format!("/bk/.2026-12-02_19-54-32Z.osrs-tmp/{}", FileKind::ALL[1].file_name()));
        assert!(take_snapshot(&fs, "/game".as_ref(), "/bk".as_ref(), now(), &Origin::Save).is_err());
        assert_eq!(under_bk(&fs), ["/bk/2026-12-01_10-00-00Z/", "/bk/2026-12-01_10-00-00Z/entryswaps.dat"]);
    }

    /// A `MemFs` whose write of `landed` puts the file in place and then fails, as a root
    /// write that times out after its `mv` does; and whose renames fail when `no_rename`.
    #[derive(Default)]
    struct LandsThenFails {
        fs: MemFs,
        landed: PathBuf,
        no_rename: bool,
        /// The rename is done, then fails.
        rename_lands: bool,
        /// Another writer makes this folder right after each listing.
        raced: Option<&'static str>,
        /// Making this folder is done, then fails.
        dir_lands: Option<&'static str>,
    }

    impl Fs for LandsThenFails {
        fn read(&self, p: &Path) -> io::Result<Vec<u8>> {
            self.fs.read(p)
        }
        fn write(&self, p: &Path, d: &[u8]) -> io::Result<()> {
            self.fs.write(p, d)?;
            if p == self.landed {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "su: timed out"));
            }
            Ok(())
        }
        fn info(&self, p: &Path) -> io::Result<Option<crate::FileInfo>> {
            self.fs.info(p)
        }
        fn is_dir(&self, p: &Path) -> io::Result<bool> {
            self.fs.is_dir(p)
        }
        fn create_dir_all(&self, p: &Path) -> io::Result<()> {
            self.fs.create_dir_all(p)
        }
        fn create_dir(&self, p: &Path) -> io::Result<()> {
            self.fs.create_dir(p)?;
            if self.dir_lands.is_some_and(|d| p == Path::new(d)) {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "su: timed out"));
            }
            Ok(())
        }
        fn list_entries_deep(&self, dir: &Path) -> io::Result<Vec<(Entry, Vec<Entry>)>> {
            let r = self.fs.list_entries_deep(dir);
            if let Some(d) = self.raced {
                self.fs.mkdir(d);
            }
            r
        }
        fn fix_app_perms(&self, p: &Path) -> io::Result<Option<String>> {
            self.fs.fix_app_perms(p)
        }
        fn game_running(&self) -> io::Result<bool> {
            self.fs.game_running()
        }
        fn stop_game(&self) -> io::Result<()> {
            self.fs.stop_game()
        }
        fn list_dir(&self, p: &Path) -> io::Result<Vec<String>> {
            self.fs.list_dir(p)
        }
        fn list_entries(&self, p: &Path) -> io::Result<Vec<Entry>> {
            self.fs.list_entries(p)
        }
        fn remove_dir_all(&self, p: &Path) -> io::Result<()> {
            self.fs.remove_dir_all(p)
        }
        fn remove_file(&self, p: &Path) -> io::Result<()> {
            self.fs.remove_file(p)
        }
        fn rename_dir(&self, from: &Path, to: &Path, origin: Option<&str>) -> io::Result<()> {
            if self.no_rename {
                return Err(io::Error::other("su: mv failed"));
            }
            self.fs.rename_dir(from, to, origin)?;
            if self.rename_lands {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "su: timed out"));
            }
            Ok(())
        }
        fn remove_empty_dirs(&self, paths: &[PathBuf]) -> Vec<io::Result<()>> {
            self.fs.remove_empty_dirs(paths)
        }
    }

    /// SC-7: a write that fails after its file landed leaves no part of the set either,
    /// and nor does a rename that fails.
    #[test]
    fn a_set_whose_write_lands_then_fails_leaves_nothing() {
        for no_rename in [false, true] {
            let mem = MemFs::new();
            game(&mem, "x");
            mem.put("/bk/2026-12-01_10-00-00Z/entryswaps.dat", b"old");
            let landed = PathBuf::from(format!("/bk/.2026-12-02_19-54-32Z.osrs-tmp/{}", FileKind::ALL[1].file_name()));
            let fs = LandsThenFails { fs: mem, landed: if no_rename { PathBuf::new() } else { landed }, no_rename, ..LandsThenFails::default() };
            assert!(take_snapshot(&fs, "/game".as_ref(), "/bk".as_ref(), now(), &Origin::Save).is_err());
            assert_eq!(under_bk(&fs.fs), ["/bk/2026-12-01_10-00-00Z/", "/bk/2026-12-01_10-00-00Z/entryswaps.dat"], "no_rename {no_rename}");
        }
    }

    /// A temporary folder a crash left is in no listing. Once it is old enough, the next
    /// backup finishes one marked complete ([`SET_COMPLETE`], written last, just before
    /// the rename, in the same step): it may hold the only backup of a game file written
    /// over after it, so its half-written files go and it is renamed to its set's name
    /// (`_2` when that is taken). One without the mark is an interrupted set, some of its
    /// files or none: removed whole, never a set. A fresh one, or one of unknown age, is
    /// kept. Its name is never taken by a new set either.
    #[test]
    fn a_leftover_temporary_folder_is_finished_only_when_marked_complete() {
        use crate::accounts::tests::{a, layout};
        let fs = MemFs::new();
        let l = layout();
        let dir = norm(&l.backup_dir_for(&a()));
        let (done, some, half, fresh, unknown) = (
            ".2026-12-01_10-00-00Z.osrs-tmp",
            ".2026-12-01_11-00-00Z.osrs-tmp",
            ".2026-12-01_12-00-00Z.osrs-tmp",
            ".2026-12-02_19-50-00Z.osrs-tmp",
            ".2026-12-02_19-51-00Z.osrs-tmp",
        );
        for t in [done, some, fresh, unknown] {
            fs.put(&format!("{dir}/{t}/entryswaps.dat"), b"landed");
        }
        for t in [done, some, half, fresh, unknown] {
            fs.put(&format!("{dir}/{t}/preferences2.dat.osrs-tmp.123"), b"half");
        }
        fs.put(&format!("{dir}/{done}/{SET_COMPLETE}"), b"");
        fs.put(&format!("{dir}/2026-12-01_10-00-00Z/entryswaps.dat"), b"a set of that second");
        for t in [done, some, half] {
            fs.set_modified(&format!("{dir}/{t}"), SystemTime::from(now()) - STALE_TMP_AGE);
        }
        fs.set_modified(&format!("{dir}/{fresh}"), SystemTime::from(now()) - Duration::from_secs(60));
        let listed = |fs: &MemFs| list_backups(fs, &l, &a()).iter().map(|s| s.dir.file_name().unwrap().to_string_lossy().into_owned()).collect::<Vec<_>>();
        assert_eq!(listed(&fs), ["2026-12-01_10-00-00Z"]);
        // The temporary name of this second is taken too: the new set is `_2`.
        fs.mkdir(&format!("{dir}/.2026-12-02_19-54-32Z.osrs-tmp"));
        game(&fs, "x");
        let made = take_snapshot(&fs, "/game".as_ref(), &l.backup_dir_for(&a()), now(), &Origin::Save).unwrap();
        assert!(norm(&made[0].path).contains("/2026-12-02_19-54-32Z_2/"), "{made:?}");
        assert_eq!(listed(&fs), ["2026-12-02_19-54-32Z_2", "2026-12-01_10-00-00Z_2", "2026-12-01_10-00-00Z"]);
        assert_eq!(fs.get(&format!("{dir}/2026-12-01_10-00-00Z_2/entryswaps.dat")).unwrap(), b"landed", "finished, not deleted");
        let mut kept = fs.list_dir(&l.backup_dir_for(&a()).join("2026-12-01_10-00-00Z_2")).unwrap();
        kept.sort();
        assert_eq!(kept, [SET_COMPLETE, "entryswaps.dat"], "its half-written file gone");
        let mut left = fs.list_dir(&l.backup_dir_for(&a())).unwrap();
        left.sort();
        assert_eq!(
            left,
            [".2026-12-02_19-50-00Z.osrs-tmp", ".2026-12-02_19-51-00Z.osrs-tmp", ".2026-12-02_19-54-32Z.osrs-tmp", "2026-12-01_10-00-00Z", "2026-12-01_10-00-00Z_2", "2026-12-02_19-54-32Z_2"],
            "the unmarked ones removed whole (one with a file that landed too), the fresh and the unknown kept"
        );
    }

    /// A temporary folder another writer claims between the listing and this set's claim
    /// is never shared: this set takes the next name.
    #[test]
    fn a_set_never_shares_a_claimed_temporary_folder() {
        let mem = MemFs::new();
        game(&mem, "x");
        let fs = LandsThenFails { fs: mem, raced: Some("/bk/.2026-12-02_19-54-32Z.osrs-tmp"), ..LandsThenFails::default() };
        let made = snap(&fs, now());
        assert!(made[0].starts_with("/bk/2026-12-02_19-54-32Z_2/"), "{made:?}");
        assert!(fs.fs.list_dir("/bk/.2026-12-02_19-54-32Z.osrs-tmp".as_ref()).unwrap().is_empty(), "the other writer's folder untouched");
    }

    /// A rename that lands and then fails (a root `mv` that times out after it is done)
    /// refuses the write; the set is there whole under its name, nothing of it removed,
    /// and no temporary folder is left.
    #[test]
    fn a_rename_that_lands_then_fails_leaves_the_whole_set() {
        let mem = MemFs::new();
        game(&mem, "x");
        let fs = LandsThenFails { fs: mem, rename_lands: true, ..LandsThenFails::default() };
        assert!(take_snapshot(&fs, "/game".as_ref(), "/bk".as_ref(), now(), &Origin::Save).is_err());
        let names: Vec<String> = FileKind::ALL.iter().map(|k| format!("/bk/2026-12-02_19-54-32Z/{}", k.file_name())).collect();
        let mut want = vec!["/bk/2026-12-02_19-54-32Z/".to_string(), format!("/bk/2026-12-02_19-54-32Z/{SET_COMPLETE}"), "/bk/2026-12-02_19-54-32Z/.origin-save".to_string()];
        want.extend(names);
        want.sort();
        assert_eq!(under_bk(&fs.fs), want);
    }

    /// The backups of one kind, newest first, are those of the sets that hold it: a set
    /// without it (an edited copy's, an older single-file set) is not in the list.
    #[test]
    fn newest_first_skips_sets_without_the_kind() {
        let fs = MemFs::new();
        fs.put("/bk/2026-12-03_10-00-00Z/entryswaps.dat", b"s");
        fs.put("/bk/2026-12-02_10-00-00Z/preferences2.dat", b"p");
        fs.put("/bk/2026-12-01_10-00-00Z/preferences2.dat", b"p0");
        fs.mkdir("/bk/2026-12-04_10-00-00Z");
        let got: Vec<String> = newest_first(&fs, "/bk".as_ref(), FileKind::Preferences2).iter().map(|p| norm(p)).collect();
        assert_eq!(got, ["/bk/2026-12-02_10-00-00Z/preferences2.dat", "/bk/2026-12-01_10-00-00Z/preferences2.dat"]);
    }

    /// A temporary file left by an interrupted write (`<name>.osrs-tmp`) is in no listing:
    /// not an account's file, not an account with copies; nor is one in a set's folder.
    #[test]
    fn temporary_files_are_never_listed() {
        use crate::accounts::tests::{a, layout};
        let fs = MemFs::new();
        let l = layout();
        let tmp = |p: PathBuf| norm(&crate::fs::tmp_path(&p));
        let bk = l.backup_dir_for(&a());
        fs.put(&tmp(bk.join("2026-12-02_19-54-32Z").join("entryswaps.dat")), b"half");
        assert!(list_backups(&fs, &l, &a()).is_empty());
        assert!(backups_newest_first(&fs, &l, &a(), FileKind::EntrySwaps).is_empty());
        fs.put(&tmp(a().base(&l).unwrap().join("entryswaps.dat")), b"half");
        assert!(crate::accounts::discover(&fs, &l).accounts.is_empty());
        fs.put(&tmp(l.current_path(&a(), FileKind::EntrySwaps)), b"half");
        assert!(crate::accounts::accounts_with_copies(&fs, &l).is_empty());
    }

    /// The old flat backups (`<stem>_YYYYmmdd_HHMMSSZ[_N].dat`) are not backups any more:
    /// not listed, not the newest, never a copy to skip a backup for, left as they are.
    #[test]
    fn old_flat_backups_are_left_alone() {
        use crate::accounts::tests::{a, layout};
        let fs = MemFs::new();
        let l = layout();
        let dir = norm(&l.backup_dir_for(&a()));
        game(&fs, "x");
        for k in FileKind::ALL {
            let stem = k.file_name().strip_suffix(".dat").unwrap();
            let i = FileKind::ALL.iter().position(|x| *x == k).unwrap();
            fs.put(&format!("{dir}/{stem}_20261201_120000Z.dat"), format!("x{i}").as_bytes());
        }
        assert!(list_backups(&fs, &l, &a()).is_empty());
        assert_eq!(last_backup_at(&fs, &l, &a()), None);
        assert!(newest_first(&fs, &l.backup_dir_for(&a()), FileKind::EntrySwaps).is_empty());
        let made = take_snapshot(&fs, "/game".as_ref(), &l.backup_dir_for(&a()), now(), &Origin::Save).unwrap();
        assert!(made.iter().all(|b| b.made), "the same bytes in old files are no backup");
        let i = FileKind::ALL.iter().position(|k| *k == FileKind::EntrySwaps).unwrap();
        assert_eq!(fs.get(&format!("{dir}/entryswaps_20261201_120000Z.dat")).unwrap(), format!("x{i}").as_bytes(), "kept");
        assert_eq!(list_backups(&fs, &l, &a()).len(), 1);
    }

    /// C9: a set holding the same files as the newest set is not made again; that set is
    /// named instead. Only the newest counts.
    #[test]
    fn a_snapshot_of_the_newest_set_makes_none() {
        let fs = MemFs::new();
        let at = |h: u32| NaiveDate::from_ymd_opt(2026, 12, 2).unwrap().and_hms_opt(h, 0, 0).unwrap().and_utc();
        game(&fs, "one");
        let first = take_snapshot(&fs, "/game".as_ref(), "/bk".as_ref(), at(10), &Origin::Save).unwrap();
        assert!(first.iter().all(|b| b.made));
        let again = take_snapshot(&fs, "/game".as_ref(), "/bk".as_ref(), at(11), &Origin::Save).unwrap();
        assert_eq!(again, first.iter().map(|b| Backed { made: false, ..b.clone() }).collect::<Vec<_>>());
        game(&fs, "two");
        assert!(snap(&fs, at(12))[0].contains("/2026-12-02_12-00-00Z/"));
        game(&fs, "one");
        assert!(snap(&fs, at(13))[0].contains("/2026-12-02_13-00-00Z/"), "the newest differs");
        // A set of fewer files is no copy either.
        fs.remove(&format!("/game/{}", FileKind::ALL[2].file_name()));
        assert_eq!(snap(&fs, at(14)).len(), 2);
    }

    /// `back_up`: each file whose newest backup holds its bytes is named, not backed up
    /// again; the rest go into one new set, in the order given.
    #[test]
    fn back_up_skips_copies_of_the_newest_and_makes_one_set_of_the_rest() {
        let fs = MemFs::new();
        let at = |h: u32| NaiveDate::from_ymd_opt(2026, 12, 2).unwrap().and_hms_opt(h, 0, 0).unwrap().and_utc();
        let (p, s, alt) = (RelName::of(FileKind::Preferences2), RelName::of(FileKind::EntrySwaps), RelName::of(FileKind::EntrySwapsAlt));
        let dir = Path::new("/bk");
        let first = back_up(&fs, dir, &[(s.clone(), b"s1"), (p.clone(), b"p1")], at(10), &Origin::Save).unwrap();
        assert_eq!(first.iter().map(|b| (norm(&b.path), b.made)).collect::<Vec<_>>(), [("/bk/2026-12-02_10-00-00Z/entryswaps.dat".into(), true), ("/bk/2026-12-02_10-00-00Z/preferences2.dat".into(), true)]);
        let second = back_up(&fs, dir, &[(p.clone(), b"p1"), (s.clone(), b"s2"), (alt, b"a1")], at(11), &Origin::Save).unwrap();
        assert_eq!(
            second.iter().map(|b| (norm(&b.path), b.made)).collect::<Vec<_>>(),
            [
                ("/bk/2026-12-02_10-00-00Z/preferences2.dat".into(), false),
                ("/bk/2026-12-02_11-00-00Z/entryswaps.dat".into(), true),
                ("/bk/2026-12-02_11-00-00Z/entryswapsalt.dat".into(), true),
            ]
        );
        assert!(fs.info("/bk/2026-12-02_11-00-00Z/preferences2.dat".as_ref()).unwrap().is_none(), "only what changed");
        // Nothing new: no set.
        assert!(back_up(&fs, dir, &[(s.clone(), b"s2")], at(12), &Origin::Save).unwrap().iter().all(|b| !b.made));
        assert_eq!(list_backups_in(&fs, dir).len(), 2);
        fs.fail_reads_under("/bk");
        assert!(back_up(&fs, dir, &[(s, b"s3")], at(13), &Origin::Save).is_err(), "a folder that can't be read");
    }

    fn list_backups_in(fs: &dyn Fs, dir: &Path) -> Vec<BackupSet> {
        grouped(dir, fs.list_entries_deep(dir).unwrap_or_default())
    }

    #[test]
    fn list_backups_groups_by_folder_newest_first() {
        in_cet(list_backups_groups_by_folder);
    }

    /// [`list_backups_groups_by_folder_newest_first`], in [`Cet2026`] (+01:00).
    fn list_backups_groups_by_folder() {
        let fs = MemFs::new();
        let l = crate::accounts::tests::layout();
        let a = crate::accounts::tests::a();
        let dir = norm(&l.backup_dir_for(&a));
        let put = |n: &str, d: &[u8]| fs.put(&format!("{dir}/{n}"), d);
        put("2026-12-06_09-00-00Z/entryswaps.dat", b"1");
        put("2026-12-07_17-52-04Z/preferences2.dat", b"22");
        put("2026-12-07_17-52-04Z/entryswaps.dat", b"333");
        put("2026-12-07_17-52-04Z/notes.txt", b"x");
        put("2026-12-07_17-52-04Z_2/entryswaps.dat", b"4444");
        // Not offered: a folder of other names, an empty folder, a file named like a set,
        // a folder named like a game file in a set, the old flat files, other names,
        // another account's.
        put("2026-12-08_00-00-00Z/notes.txt", b"x");
        fs.mkdir(&format!("{dir}/2026-12-09_00-00-00Z"));
        put("2026-12-10_00-00-00Z", b"x");
        fs.mkdir(&format!("{dir}/2026-12-06_09-00-00Z/entryswapsalt.dat"));
        put("entryswaps_20261208_000000Z.dat", b"x");
        put("misc/entryswaps.dat", b"x");
        fs.put(&format!("{}/2026-12-11_00-00-00Z/entryswaps.dat", norm(&l.backup_dir_for(&crate::accounts::tests::c()))), b"x");
        let sets = list_backups(&fs, &l, &a);
        type Shown = (String, u32, String, Vec<(FileKind, String, u64)>);
        let shown: Vec<Shown> = sets
            .iter()
            .map(|s| {
                let files = s.files.iter().map(|f| (f.kind.single().unwrap(), f.path.file_name().unwrap().to_string_lossy().into_owned(), f.size)).collect();
                (shown_time(s.at), s.round, s.dir.file_name().unwrap().to_string_lossy().into_owned(), files)
            })
            .collect();
        assert_eq!(
            shown,
            vec![
                ("2026-12-07 18:52:04".into(), 2, "2026-12-07_17-52-04Z_2".into(), vec![(FileKind::EntrySwaps, "entryswaps.dat".into(), 4)]),
                (
                    "2026-12-07 18:52:04".into(),
                    1,
                    "2026-12-07_17-52-04Z".into(),
                    vec![(FileKind::EntrySwaps, "entryswaps.dat".into(), 3), (FileKind::Preferences2, "preferences2.dat".into(), 2)]
                ),
                ("2026-12-06 10:00:00".into(), 1, "2026-12-06_09-00-00Z".into(), vec![(FileKind::EntrySwaps, "entryswaps.dat".into(), 1)]),
            ]
        );
        assert_eq!(sets[1].files[0].path, l.backup_dir_for(&a).join("2026-12-07_17-52-04Z").join("entryswaps.dat"));
        assert!(list_backups(&fs, &l, &crate::accounts::tests::b()).is_empty(), "no folder");
        let newest: Vec<String> = backups_newest_first(&fs, &l, &a, FileKind::EntrySwaps).iter().map(|p| norm(p)[dir.len() + 1..].to_string()).collect();
        assert_eq!(newest, ["2026-12-07_17-52-04Z_2/entryswaps.dat", "2026-12-07_17-52-04Z/entryswaps.dat", "2026-12-06_09-00-00Z/entryswaps.dat"]);
        assert!(backups_newest_first(&fs, &l, &a, FileKind::EntrySwapsAlt).is_empty(), "only a folder so named");
        // Only the sets holding that kind, newest first.
        let named: Vec<String> = newest_first(&fs, &l.backup_dir_for(&a), FileKind::Preferences2).iter().map(|p| norm(p)[dir.len() + 1..].to_string()).collect();
        assert_eq!(named, ["2026-12-07_17-52-04Z/preferences2.dat"]);
    }

    // ---- UTC names (P10: the repeated hour when clocks go back) ----

    use super::test_zone::{in_cet, Cet2026};
    use crate::retention::{self, Keep};

    fn utc(m: u32, d: u32, h: u32, min: u32) -> DateTime<Utc> {
        NaiveDate::from_ymd_opt(2026, m, d).unwrap().and_hms_opt(h, min, 0).unwrap().and_utc()
    }

    /// Each path as `<folder>/<name>`.
    fn names(paths: &[PathBuf]) -> Vec<String> {
        paths.iter().map(|p| norm(p).rsplit('/').take(2).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("/")).collect()
    }

    /// Times are shown in the device's local time, as "2026-12-07 18:52:04".
    #[test]
    fn times_are_shown_in_local_time() {
        let t = utc(12, 7, 17, 52) + chrono::Duration::seconds(4);
        assert_eq!(shown_time_in(t, &Cet2026), "2026-12-07 18:52:04");
        assert_eq!(shown_time_in(utc(10, 25, 0, 30), &Cet2026), "2026-10-25 02:30:00");
        assert_eq!(shown_time_in(utc(10, 25, 1, 30), &Cet2026), "2026-10-25 02:30:00");
        assert_eq!(shown_time_in(t, &chrono::FixedOffset::east_opt(-5 * 3600).unwrap()), "2026-12-07 12:52:04");
        assert_eq!(in_cet(|| shown_time(t)), "2026-12-07 18:52:04");
        assert_eq!(shown_time(t), t.with_timezone(&Local).format("%Y-%m-%d %H:%M:%S").to_string(), "the device's zone");
    }

    /// Two backups 40 minutes apart across the repeated hour (02:50 summer time, then
    /// 02:30 winter time): the later one is the newest everywhere.
    #[test]
    fn backups_across_the_repeated_hour_keep_their_order() {
        in_cet(|| {
            let fs = MemFs::new();
            let l = crate::accounts::tests::layout();
            let a = crate::accounts::tests::a();
            let dir = l.backup_dir_for(&a);
            let back = |data: &[u8], t: DateTime<Utc>| back_up(&fs, &dir, &[(RelName::of(FileKind::EntrySwaps), data)], t, &Origin::Save).unwrap().remove(0);
            // Four older ones, a day apart.
            for d in 20..24 {
                back(format!("old {d}").as_bytes(), utc(10, d, 12, 0));
            }
            let first = back(b"first", utc(10, 25, 0, 50));
            let second = back(b"second", utc(10, 25, 1, 30));
            assert_eq!(names(&[first.path.clone(), second.path.clone()]), ["2026-10-25_00-50-00Z/entryswaps.dat", "2026-10-25_01-30-00Z/entryswaps.dat"]);
            let newest = backups_newest_first(&fs, &l, &a, FileKind::EntrySwaps);
            assert_eq!(newest[..2], [second.path.clone(), first.path.clone()]);
            let sets = list_backups(&fs, &l, &a);
            assert_eq!(sets[0].at, utc(10, 25, 1, 30));
            assert_eq!(sets[1].at, utc(10, 25, 0, 50));
            // Both show as 02:30 / 02:50 local, the later one first.
            assert_eq!(shown_time(sets[0].at), "2026-10-25 02:30:00");
            assert_eq!(shown_time(sets[1].at), "2026-10-25 02:50:00");
            // Dedupe: the file still holds the second's bytes, so no new backup.
            let again = back(b"second", utc(10, 25, 1, 40));
            assert_eq!(again, Backed { path: second.path.clone(), made: false });
            // Retention: of six, the last 5 keep the second; the oldest goes.
            let all = retention::list(&fs, &l, std::slice::from_ref(&a));
            let doomed: Vec<PathBuf> = retention::plan(&all, Keep::Last(5), &Default::default()).into_iter().map(|b| b.path).collect();
            assert_eq!(names(&doomed), ["2026-10-20_12-00-00Z/entryswaps.dat"]);
            // Four newer ones: of the pair, the earlier goes and the later stays.
            for d in 26..30 {
                back(format!("new {d}").as_bytes(), utc(10, d, 12, 0));
            }
            let all = retention::list(&fs, &l, std::slice::from_ref(&a));
            let doomed: Vec<PathBuf> = retention::plan(&all, Keep::Last(5), &Default::default()).into_iter().map(|b| b.path).collect();
            assert_eq!(
                names(&doomed),
                ["2026-10-25_00-50-00Z/entryswaps.dat", "2026-10-23_12-00-00Z/entryswaps.dat", "2026-10-22_12-00-00Z/entryswaps.dat", "2026-10-21_12-00-00Z/entryswaps.dat", "2026-10-20_12-00-00Z/entryswaps.dat"]
            );
        });
    }

    /// The newest backup's instant, from folder names alone: what the first listed set
    /// says. None without backups.
    #[test]
    fn last_backup_at_matches_list_backups_first() {
        let fs = MemFs::new();
        let l = crate::accounts::tests::layout();
        let a = crate::accounts::tests::a();
        let dir = norm(&l.backup_dir_for(&a));
        assert_eq!(last_backup_at(&fs, &l, &a), None, "no folder");
        for n in ["2026-10-25_01-30-00Z/entryswaps.dat", "2026-10-25_00-50-00Z/preferences2.dat", "2026-10-25_00-50-00Z_2/entryswaps.dat", "notes.txt", "entryswaps_20261026_090000Z.dat"] {
            fs.put(&format!("{dir}/{n}"), b"x");
        }
        assert_eq!(list_backups(&fs, &l, &a).len(), 3);
        assert_eq!(last_backup_at(&fs, &l, &a), Some(list_backups(&fs, &l, &a)[0].at));
        assert_eq!(last_backup_at(&fs, &l, &a), Some(utc(10, 25, 1, 30)));
        // P3-3: names only (one `list_dir`), never a look inside every set.
        let counted = crate::fs::counting::Counting::new(fs);
        assert_eq!(last_backup_at(&counted, &l, &a), Some(utc(10, 25, 1, 30)));
        assert_eq!(counted.calls(), std::collections::BTreeMap::from([("list_dir", 1)]));
        assert!(crate::accounts::accounts_with_backups(&counted, &l).contains(&a));
        assert_eq!(counted.of("list_entries") + counted.of("list_entries_deep"), 0, "{:?}", counted.calls());
    }

    /// The strict listing: a missing folder has none; one that can't be listed is an
    /// error that says so, never "no backups".
    #[test]
    fn list_backups_strict_says_when_it_could_not_read() {
        let fs = MemFs::new();
        let l = crate::accounts::tests::layout();
        let a = crate::accounts::tests::a();
        assert_eq!(list_backups_strict(&fs, &l, &a), Ok(Vec::new()));
        let dir = norm(&l.backup_dir_for(&a));
        fs.put(&format!("{dir}/2026-12-06_10-00-00Z/entryswaps.dat"), b"1");
        assert_eq!(list_backups_strict(&fs, &l, &a), Ok(list_backups(&fs, &l, &a)));
        fs.fail_reads_under(&dir);
        let e = list_backups_strict(&fs, &l, &a).unwrap_err();
        assert_eq!(e, format!("Could not read the backups in {}: MemFs: listing blocked", l.backup_dir_for(&a).display()));
        assert!(list_backups(&fs, &l, &a).is_empty(), "the lenient one lists none");
    }

    /// Listing an account's backups is one call, however many there are (on the phone
    /// each `Fs` call is a root command): not one per folder.
    #[test]
    fn list_backups_makes_one_root_call() {
        use crate::accounts::tests::{a, layout};
        let mem = MemFs::new();
        let l = layout();
        let dir = norm(&l.backup_dir_for(&a()));
        for d in 0..100 {
            for k in FileKind::ALL {
                mem.put(&format!("{dir}/2026-11-{:02}_{:02}-00-00Z/{}", d % 28 + 1, d / 28, k.file_name()), b"x");
            }
        }
        let fs = crate::fs::counting::Counting::new(mem);
        let sets = list_backups(&fs, &l, &a());
        assert_eq!(sets.iter().map(|s| s.files.len()).sum::<usize>(), 300);
        assert_eq!(fs.calls(), std::collections::BTreeMap::from([("list_set_tree", 1)]));
        fs.reset();
        assert_eq!(backups_newest_first(&fs, &l, &a(), FileKind::EntrySwaps).len(), 100);
        assert_eq!(fs.total(), 1, "{:?}", fs.calls());
    }

    /// What an older version's prune left of a set (Highlights files, recording no kind:
    /// no mark, no game file) is no backup to pick: never listed, strict or not, though
    /// the prune still sees it as a set (and takes it, see `retention`).
    #[test]
    fn a_set_recording_no_kind_is_never_listed() {
        use crate::accounts::tests::{a, layout};
        let (fs, l) = (MemFs::new(), layout());
        let dir = norm(&l.backup_dir_for(&a()));
        fs.put(&format!("{dir}/2026-11-01_10-00-00Z/Highlights/groups_hl.json"), br#"{"5":["a"]}"#);
        for k in FileKind::ALL {
            fs.put(&format!("{dir}/2026-11-02_10-00-00Z/{}", k.file_name()), b"x");
        }
        let at = |s: &BackupSet| s.dir.file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(list_backups(&fs, &l, &a()).iter().map(at).collect::<Vec<_>>(), ["2026-11-02_10-00-00Z"]);
        assert_eq!(list_backups_strict(&fs, &l, &a()).unwrap().iter().map(at).collect::<Vec<_>>(), ["2026-11-02_10-00-00Z"]);
        let cat = catalog();
        let all = grouped_in(&cat, &l.backup_dir_for(&a()), fs.list_set_tree(&l.backup_dir_for(&a()), &subfolders(&cat)).unwrap());
        assert_eq!(all.len(), 2, "the prune's view keeps it");
    }

    /// Each origin has a token of `[A-Za-z0-9_-]` that parses back to it; nothing else
    /// parses.
    #[test]
    fn origin_tokens_round_trip() {
        use crate::accounts::tests::a;
        use crate::layout::Place;
        let at = NaiveDate::from_ymd_opt(2026, 12, 17).unwrap().and_hms_opt(12, 58, 0).unwrap().and_utc();
        let all = [Origin::Save, Origin::BackUpNow, Origin::CopyFrom(a()), Origin::Restore(at)];
        let tokens: Vec<String> = all.iter().map(Origin::token).collect();
        assert_eq!(tokens, ["save".to_string(), "back-up-now".into(), format!("copy-from-{}", a().key()), "restore-2026-12-17_12-58-00Z".into()]);
        for o in &all {
            assert_eq!(Origin::parse(&o.token()), Some(o.clone()), "{o:?}");
        }
        assert_eq!(Origin::parse("copy-from-u0-5555555555555555555"), Some(Origin::CopyFrom(AccountId::new(Place::U0, "5555555555555555555"))));
        assert_eq!(Origin::parse("copy-from-pc-12222222222222222222"), Some(Origin::CopyFrom(AccountId::new(Place::Pc, "12222222222222222222"))));
        for bad in ["x y", "", "Save", "save ", "back-up-now-", "copy-from-", "copy-from-u0", "copy-from-u0-x", "copy-from-u0-5555 5", "restore-", "restore-2026-12-17", "restore-2026-12-17_12-58-00Z_2", "restore-.2026-12-17_12-58-00Z"] {
            assert_eq!(Origin::parse(bad), None, "{bad:?}");
        }
    }

    /// A set records what made it in an empty marker file (`.origin-<token>`), made in the
    /// same step as its completion mark: the listing says it, with no extra read. A set
    /// without one (an older set) lists none; neither is a file of the set.
    fn origin_case(fs: &dyn Fs, root: &Path) {
        let (game, bk) = (root.join("game"), root.join("bk"));
        fs.create_dir_all(&game).unwrap();
        fs.write(&game.join(FileKind::EntrySwaps.file_name()), b"s").unwrap();
        let old = bk.join("2026-12-01_10-00-00Z");
        fs.create_dir_all(&old).unwrap();
        fs.write(&old.join(FileKind::EntrySwaps.file_name()), b"old").unwrap();
        take_snapshot(fs, &game, &bk, now(), &Origin::Save).unwrap();
        let sets = list_backups_in(fs, &bk);
        assert_eq!(sets.iter().map(|s| (s.origin.clone(), s.files.len())).collect::<Vec<_>>(), [(Some(Origin::Save), 1), (None, 1)]);
        let mut names = fs.list_dir(&sets[0].dir).unwrap();
        names.sort();
        assert_eq!(names, [SET_COMPLETE, ".origin-save", "Highlights", "entryswaps.dat"]);
    }

    #[test]
    fn a_set_lists_its_origin() {
        let mem = MemFs::new();
        mem.mkdir("/r");
        origin_case(&mem, Path::new("/r"));
        let dir = std::env::temp_dir().join(format!("osrs-sync-backup-origin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        origin_case(&crate::fs::LocalFs, &dir);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A stale set marked complete holds the origin marker its lost rename wrote: finishing
    /// it keeps that marker (no second one) and the set lists it.
    #[test]
    fn a_finished_stale_set_keeps_its_origin() {
        let fs = MemFs::new();
        let t = ".2026-12-01_10-00-00Z.osrs-tmp";
        fs.put(&format!("/bk/{t}/entryswaps.dat"), b"landed");
        fs.put(&format!("/bk/{t}/{SET_COMPLETE}"), b"");
        fs.put(&format!("/bk/{t}/.origin-save"), b"");
        fs.set_modified(&format!("/bk/{t}"), SystemTime::from(now()) - STALE_TMP_AGE);
        game(&fs, "x");
        take_snapshot(&fs, "/game".as_ref(), "/bk".as_ref(), now(), &Origin::BackUpNow).unwrap();
        let sets = list_backups_in(&fs, "/bk".as_ref());
        let got: Vec<(String, Option<Origin>)> = sets.iter().map(|s| (s.dir.file_name().unwrap().to_string_lossy().into_owned(), s.origin.clone())).collect();
        assert_eq!(got, [("2026-12-02_19-54-32Z".to_string(), Some(Origin::BackUpNow)), ("2026-12-01_10-00-00Z".to_string(), Some(Origin::Save))]);
        let marks = fs.list_dir("/bk/2026-12-01_10-00-00Z".as_ref()).unwrap().into_iter().filter(|n| n.starts_with(crate::fs::ORIGIN_PREFIX)).collect::<Vec<_>>();
        assert_eq!(marks, [".origin-save"], "exactly one marker");
    }

    /// Golden: an account's backups folder as today's versions leave it (sets in rounds,
    /// completion marks, origin markers parsed and not, a stray file in a set and beside
    /// them, an old flat backup, a folder that is no set, a set holding a folder, an empty
    /// set-named folder, a leftover temporary folder) lists, dedupes, prunes and is planned
    /// for Delete… exactly so.
    #[test]
    fn an_old_backup_tree_reads_as_before() {
        use crate::accounts::tests::{a, c, layout};
        let fs = MemFs::new();
        let l = layout();
        let bk = l.backup_dir_for(&a());
        let dir = norm(&bk);
        let copy = format!(".origin-copy-from-{}", c().key());
        let tree: Vec<(String, &[u8])> = vec![
            ("2026-10-01_10-00-00Z/entryswaps.dat".into(), b"e1"),
            (format!("2026-10-01_10-00-00Z/{SET_COMPLETE}"), b""),
            ("2026-10-02_10-00-00Z/entryswaps.dat".into(), b"e22"),
            ("2026-10-03_10-00-00Z/entryswaps.dat".into(), b"e333"),
            ("2026-10-03_10-00-00Z/.origin-save".into(), b""),
            ("2026-11-02_10-00-00Z/entryswaps.dat".into(), b"mine"),
            ("2026-11-02_10-00-00Z/mine/x.txt".into(), b"x"),
            ("2026-12-01_10-00-00Z/entryswaps.dat".into(), b"swaps"),
            ("2026-12-01_10-00-00Z/preferences2.dat".into(), b"prefs-1"),
            (format!("2026-12-01_10-00-00Z/{SET_COMPLETE}"), b""),
            ("2026-12-01_10-00-00Z/.origin-save".into(), b""),
            ("2026-12-01_10-00-00Z_2/entryswapsalt.dat".into(), b"alt"),
            (format!("2026-12-01_10-00-00Z_2/{SET_COMPLETE}"), b""),
            (format!("2026-12-01_10-00-00Z_2/{copy}"), b""),
            ("2026-12-02_09-00-00Z/entryswaps.dat".into(), b"swaps-2"),
            ("2026-12-02_09-00-00Z/.origin-from-a-later-version".into(), b""),
            ("2026-12-02_09-00-00Z/notes.txt".into(), b"n"),
            ("2026-12-03_08-00-00Z/preferences2.dat".into(), b"prefs-3"),
            ("entryswaps_20261130_120000Z.dat".into(), b"flat"),
            ("notes.txt".into(), b"n"),
            ("misc/entryswaps.dat".into(), b"m"),
            (".2026-12-04_07-00-00Z.osrs-tmp/entryswaps.dat".into(), b"t"),
        ];
        for (n, d) in &tree {
            fs.put(&format!("{dir}/{n}"), d);
        }
        fs.mkdir(&format!("{dir}/2026-12-05_00-00-00Z"));
        let t = |n: &str| parse_backup_folder(n).unwrap().0;
        let rel = |p: &Path| norm(p)[dir.len() + 1..].to_string();
        type Shown = (String, DateTime<Utc>, u32, Option<Origin>, Vec<String>, usize);
        let shown = |sets: &[BackupSet]| -> Vec<Shown> {
            sets.iter().map(|s| (rel(&s.dir), s.at, s.round, s.origin.clone(), s.markers.clone(), s.files.len())).collect()
        };
        let listed = shown(&list_backups(&fs, &l, &a()));
        let want: Vec<Shown> = vec![
            ("2026-12-03_08-00-00Z".into(), t("2026-12-03_08-00-00Z"), 1, None, vec![], 1),
            ("2026-12-02_09-00-00Z".into(), t("2026-12-02_09-00-00Z"), 1, None, vec![".origin-from-a-later-version".into()], 1),
            ("2026-12-01_10-00-00Z_2".into(), t("2026-12-01_10-00-00Z"), 2, Some(Origin::CopyFrom(c())), vec![copy.clone()], 1),
            ("2026-12-01_10-00-00Z".into(), t("2026-12-01_10-00-00Z"), 1, Some(Origin::Save), vec![".origin-save".into()], 2),
            ("2026-11-02_10-00-00Z".into(), t("2026-11-02_10-00-00Z"), 1, None, vec![], 1),
            ("2026-10-03_10-00-00Z".into(), t("2026-10-03_10-00-00Z"), 1, Some(Origin::Save), vec![".origin-save".into()], 1),
            ("2026-10-02_10-00-00Z".into(), t("2026-10-02_10-00-00Z"), 1, None, vec![], 1),
            ("2026-10-01_10-00-00Z".into(), t("2026-10-01_10-00-00Z"), 1, None, vec![], 1),
        ];
        assert_eq!(listed, want);
        assert_eq!(list_backups_strict(&fs, &l, &a()).map(|s| shown(&s)), Ok(want.clone()));
        let per_kind: Vec<Vec<String>> = FileKind::ALL.iter().map(|k| newest_first(&fs, &bk, *k).iter().map(|p| rel(p)).collect()).collect();
        assert_eq!(
            per_kind,
            [
                vec![
                    "2026-12-02_09-00-00Z/entryswaps.dat",
                    "2026-12-01_10-00-00Z/entryswaps.dat",
                    "2026-11-02_10-00-00Z/entryswaps.dat",
                    "2026-10-03_10-00-00Z/entryswaps.dat",
                    "2026-10-02_10-00-00Z/entryswaps.dat",
                    "2026-10-01_10-00-00Z/entryswaps.dat"
                ],
                vec!["2026-12-01_10-00-00Z_2/entryswapsalt.dat"],
                vec!["2026-12-03_08-00-00Z/preferences2.dat", "2026-12-01_10-00-00Z/preferences2.dat"],
            ]
            .map(|v| v.into_iter().map(String::from).collect::<Vec<_>>())
        );
        assert_eq!(last_backup_at(&fs, &l, &a()), Some(t("2026-12-05_00-00-00Z")), "names only: the empty folder counts");
        // Delete… would take the sets and the temporary folder, keep the rest.
        let plan = crate::delete::backups_to_delete(&fs, &bk).unwrap();
        let sets = ["2026-10-01_10-00-00Z", "2026-10-02_10-00-00Z", "2026-10-03_10-00-00Z", "2026-12-01_10-00-00Z", "2026-12-01_10-00-00Z", "2026-12-02_09-00-00Z", "2026-12-03_08-00-00Z"];
        assert_eq!(plan.sets, sets.map(t).to_vec());
        assert_eq!((plan.kept_files, plan.kept_folders), (2, 4), "{plan:?}");
        // A snapshot of what the newest set holds makes none (of the kinds that set was made
        // with: one that doesn't record Highlights is no copy of a game with none, see the
        // end).
        fs.put("/game/preferences2.dat", b"prefs-3");
        let same = take_snapshot_in(&fs, &old_catalog(), "/game".as_ref(), &bk, now(), &Origin::Save).unwrap();
        assert_eq!(same, [Backed { path: bk.join("2026-12-03_08-00-00Z").join("preferences2.dat"), made: false }]);
        // The last 5 keep the newest five sets and the newest of each kind: the three
        // oldest go, their marks with them, nothing else.
        let all = retention::list(&fs, &l, std::slice::from_ref(&a()));
        assert_eq!(all.len(), 9);
        let doomed = retention::plan(&all, Keep::Last(5), &Default::default());
        assert_eq!(doomed.iter().map(|b| rel(&b.path)).collect::<Vec<_>>(), ["2026-10-03_10-00-00Z/entryswaps.dat", "2026-10-02_10-00-00Z/entryswaps.dat", "2026-10-01_10-00-00Z/entryswaps.dat"]);
        let mut rep = crate::report::Report::default();
        retention::delete(&fs, &l, &doomed, &mut rep);
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        let mut left: Vec<String> = fs.paths().into_iter().filter(|p| p.starts_with(&format!("{dir}/"))).map(|p| p[dir.len() + 1..].to_string()).collect();
        left.sort();
        let mut want: Vec<String> = tree.iter().map(|(n, _)| n.clone()).filter(|n| !n.starts_with("2026-10-")).collect();
        want.sort();
        assert_eq!(left, want);
        for gone in ["2026-10-01_10-00-00Z", "2026-10-02_10-00-00Z", "2026-10-03_10-00-00Z"] {
            assert!(!fs.is_dir(&bk.join(gone)).unwrap(), "{gone}");
        }
        assert!(fs.is_dir(&bk.join("2026-12-05_00-00-00Z")).unwrap());
        // This version backs up the game anew: no old set records its Highlights as none.
        let made = take_snapshot(&fs, "/game".as_ref(), &bk, now(), &Origin::Save).unwrap();
        assert!(made.iter().all(|b| b.made), "{made:?}");
        let set = list_backups_in(&fs, &bk).into_iter().find(|s| made[0].path.starts_with(&s.dir)).unwrap();
        assert_eq!(set.recorded, [FileKind::Preferences2.into(), Kind::Highlights]);
    }

    // ---- Sets of named files (a folder-shaped kind) ----

    fn json(n: &str) -> bool {
        n.ends_with(".json")
    }

    /// A made-up catalog: entryswaps.dat, and a folder-shaped kind `Tst/*.json` (labelled
    /// as preferences2's kind: the label is all a test needs).
    fn tst_catalog() -> Vec<(Kind, Shape)> {
        vec![(FileKind::EntrySwaps.into(), Shape::One("entryswaps.dat")), (FileKind::Preferences2.into(), Shape::Folder { dir: "Tst", accepts: json })]
    }

    fn rel(s: &str) -> RelName {
        RelName::new(s).unwrap()
    }

    /// `base` holding entryswaps.dat and `Tst/a.json`, `Tst/b.json` (and a file the kind
    /// doesn't take), each `data` and its name.
    fn tst_game(fs: &dyn Fs, base: &Path, data: &str) {
        fs.create_dir_all(&base.join("Tst")).unwrap();
        for n in ["entryswaps.dat", "Tst/a.json", "Tst/b.json", "Tst/skip.txt"] {
            fs.write(&rel(n).path_in(base), format!("{data} {n}").as_bytes()).unwrap();
        }
    }

    fn tst_sets(fs: &dyn Fs, cat: &Catalog, bk: &Path) -> Vec<BackupSet> {
        grouped_in(cat, bk, listing(fs, cat, bk).unwrap())
    }

    /// A set of a folder-shaped kind: its files written in that kind's folder in the set,
    /// listed with their names, kinds and sizes, the kinds it holds recorded, each path
    /// parsed back to its kind and name; the same files again make no set.
    fn folder_set_case(fs: &dyn Fs, root: &Path) {
        let cat = tst_catalog();
        let (game, bk) = (root.join("game"), root.join("bk"));
        tst_game(fs, &game, "one");
        let made = take_snapshot_in(fs, &cat, &game, &bk, now(), &Origin::Save).unwrap();
        let folder = bk.join("2026-12-02_19-54-32Z");
        let want: Vec<PathBuf> = ["entryswaps.dat", "Tst/a.json", "Tst/b.json"].iter().map(|n| rel(n).path_in(&folder)).collect();
        assert_eq!(made.iter().map(|b| (b.path.clone(), b.made)).collect::<Vec<_>>(), want.iter().map(|p| (p.clone(), true)).collect::<Vec<_>>());
        assert_eq!(fs.read(&want[1]).unwrap(), b"one Tst/a.json");
        let sets = tst_sets(fs, &cat, &bk);
        assert_eq!(sets.len(), 1);
        let shown: Vec<(Kind, String, PathBuf, u64)> = sets[0].files.iter().map(|f| (f.kind, f.name.to_string(), f.path.clone(), f.size)).collect();
        let (es, tst) = (cat[0].0, cat[1].0);
        assert_eq!(
            shown,
            vec![(es, "entryswaps.dat".into(), want[0].clone(), 18), (tst, "Tst/a.json".into(), want[1].clone(), 14), (tst, "Tst/b.json".into(), want[2].clone(), 14)]
        );
        assert_eq!(sets[0].recorded, vec![es, tst]);
        assert_eq!(sets[0].origin, Some(Origin::Save));
        for f in &sets[0].files {
            assert_eq!(parse_backup_path_in(&cat, &f.path), Some((f.kind, f.name.clone(), now(), 1)), "{:?}", f.path);
            assert_eq!(set_folder_of(&f.path, &f.name).as_deref(), Some(folder.as_path()));
        }
        assert_eq!(parse_backup_path_in(&cat, &folder.join("Tst").join("skip.txt")), None);
        assert_eq!(parse_backup_path(&want[1]), None, "no kind of the app's is a folder yet");
        let again = take_snapshot_in(fs, &cat, &game, &bk, now() + chrono::Duration::hours(1), &Origin::Save).unwrap();
        assert!(again.iter().all(|b| !b.made) && again.iter().map(|b| &b.path).eq(want.iter()), "{again:?}");
        // One file of the folder changed: the whole kind goes in a new set (a set holds
        // all of a folder-shaped kind's files, or none).
        fs.write(&game.join("Tst").join("b.json"), b"two").unwrap();
        let files: Vec<(RelName, &[u8])> = vec![(rel("Tst/a.json"), b"one Tst/a.json"), (rel("Tst/b.json"), b"two")];
        let backed = back_up_in(fs, &cat, &bk, &files, &[], now() + chrono::Duration::hours(2), &Origin::Save).unwrap();
        let next = bk.join("2026-12-02_21-54-32Z");
        assert_eq!(backed, [Backed { path: rel("Tst/a.json").path_in(&next), made: true }, Backed { path: rel("Tst/b.json").path_in(&next), made: true }]);
        let newest = &tst_sets(fs, &cat, &bk)[0];
        assert_eq!(newest.files.iter().map(|f| f.name.to_string()).collect::<Vec<_>>(), ["Tst/a.json", "Tst/b.json"]);
        assert_eq!(newest.recorded, vec![tst]);
    }

    #[test]
    fn a_folder_shaped_set_is_written_listed_and_parsed() {
        let mem = MemFs::new();
        mem.mkdir("/r");
        folder_set_case(&mem, Path::new("/r"));
        let dir = std::env::temp_dir().join(format!("osrs-sync-backup-folder-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        folder_set_case(&crate::fs::LocalFs, &dir);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// `back_up` of a folder-shaped kind goes by kind: unchanged (the same names and bytes
    /// as the newest set holding the kind) it is skipped whole, each file named in that
    /// set; a file changed, added or removed backs up every file given of it. A one-file
    /// kind beside it still goes by its own file.
    #[test]
    fn back_up_takes_a_folder_kind_whole_or_not_at_all() {
        let cat = tst_catalog();
        let fs = MemFs::new();
        let bk = Path::new("/bk");
        let at = |h: i64| now() + chrono::Duration::hours(h);
        let folder = |h: i64| bk.join(folder_name(at(h), 1));
        let first: Vec<(RelName, &[u8])> = vec![(rel("entryswaps.dat"), b"e1"), (rel("Tst/a.json"), b"a"), (rel("Tst/b.json"), b"b")];
        back_up_in(&fs, &cat, bk, &first, &[], at(0), &Origin::Save).unwrap();
        // Unchanged kind, changed one-file kind: only entryswaps.dat is made.
        let second: Vec<(RelName, &[u8])> = vec![(rel("entryswaps.dat"), b"e2"), (rel("Tst/a.json"), b"a"), (rel("Tst/b.json"), b"b")];
        let got = back_up_in(&fs, &cat, bk, &second, &[], at(1), &Origin::Save).unwrap();
        let named = |h: i64, n: &str, made: bool| Backed { path: rel(n).path_in(&folder(h)), made };
        assert_eq!(got, [named(1, "entryswaps.dat", true), named(0, "Tst/a.json", false), named(0, "Tst/b.json", false)]);
        // A file removed (b.json gone): the kind is backed up whole, as it now is.
        let third: Vec<(RelName, &[u8])> = vec![(rel("Tst/a.json"), b"a")];
        assert_eq!(back_up_in(&fs, &cat, bk, &third, &[], at(2), &Origin::Save).unwrap(), [named(2, "Tst/a.json", true)]);
        // A file added: whole again.
        let fourth: Vec<(RelName, &[u8])> = vec![(rel("Tst/a.json"), b"a"), (rel("Tst/c.json"), b"c")];
        assert_eq!(back_up_in(&fs, &cat, bk, &fourth, &[], at(3), &Origin::Save).unwrap(), [named(3, "Tst/a.json", true), named(3, "Tst/c.json", true)]);
        // And the same again: skipped whole, named in the newest set holding the kind.
        assert_eq!(back_up_in(&fs, &cat, bk, &fourth, &[], at(4), &Origin::Save).unwrap(), [named(3, "Tst/a.json", false), named(3, "Tst/c.json", false)]);
        let sets = tst_sets(&fs, &cat, bk);
        assert_eq!(sets.len(), 4);
        assert_eq!(sets[1].files.iter().map(|f| f.name.to_string()).collect::<Vec<_>>(), ["Tst/a.json"], "the set after the removal holds the kind as it was");
    }

    /// A folder-shaped kind's folder in a set with none of its files in it records that
    /// kind (it had none); a set of nothing else is no set. A name of no kind, or one given
    /// twice, is refused with nothing written.
    #[test]
    fn a_kind_with_no_files_is_recorded_by_its_folder() {
        let cat = tst_catalog();
        let fs = MemFs::new();
        fs.put("/bk/2026-12-01_10-00-00Z/entryswaps.dat", b"e");
        fs.mkdir("/bk/2026-12-01_10-00-00Z/Tst");
        fs.mkdir("/bk/2026-12-02_10-00-00Z/Tst");
        fs.put("/bk/2026-12-03_10-00-00Z/Tst", b"a file, not the folder");
        fs.put("/bk/2026-12-03_10-00-00Z/entryswaps.dat", b"e");
        let sets = tst_sets(&fs, &cat, Path::new("/bk"));
        let got: Vec<(String, Vec<Kind>, usize)> = sets.iter().map(|s| (s.dir.file_name().unwrap().to_string_lossy().into_owned(), s.recorded.clone(), s.files.len())).collect();
        assert_eq!(got, [("2026-12-03_10-00-00Z".to_string(), vec![cat[0].0], 1), ("2026-12-01_10-00-00Z".to_string(), vec![cat[0].0, cat[1].0], 1)]);
        let before = under_bk(&fs);
        for files in [vec![(rel("other.dat"), &b"x"[..])], vec![(rel("Tst/x.txt"), &b"x"[..])], vec![(rel("Tst/a.json"), &b"1"[..]), (rel("Tst/a.json"), &b"2"[..])]] {
            let e = back_up_in(&fs, &cat, Path::new("/bk"), &files, &[], now(), &Origin::Save).unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::InvalidInput, "{files:?}");
        }
        assert_eq!(under_bk(&fs), before);
    }

    /// Telling a backup is already there reads the newest set's files in one batch (on
    /// the phone one root command), however many a folder-shaped kind holds: not one
    /// read each.
    #[test]
    fn the_same_set_is_read_in_one_batch() {
        let cat = tst_catalog();
        let mem = MemFs::new();
        tst_game(&mem, Path::new("/game"), "one");
        for i in 0..20 {
            mem.put(&format!("/game/Tst/{i}_thl.json"), format!("{{\"{i}\":[]}}").as_bytes());
        }
        take_snapshot_in(&mem, &cat, "/game".as_ref(), "/bk".as_ref(), now(), &Origin::Save).unwrap();
        let fs = crate::fs::counting::Counting::new(mem);
        let later = now() + chrono::Duration::hours(1);
        // The calls of method `what` that read in `/bk` (the game's files are read apart).
        let in_bk = |what: &str| fs.log().iter().filter(|l| l.split_once(' ').is_some_and(|(m, arg)| m == what && arg.contains("bk"))).count();
        let again = take_snapshot_in(&fs, &cat, "/game".as_ref(), "/bk".as_ref(), later, &Origin::Save).unwrap();
        assert!(again.iter().all(|b| !b.made), "{again:?}");
        assert_eq!((in_bk("read"), in_bk("read_many")), (0, 1), "{:?}", fs.log());
        // Back up of the same files: the same.
        let files: Vec<(RelName, Vec<u8>)> = crate::kind::read_set(&fs.inner, &cat[1].1, "/game".as_ref()).unwrap().into_iter().chain([(rel("entryswaps.dat"), fs.inner.get("/game/entryswaps.dat").unwrap())]).collect();
        let given: Vec<(RelName, &[u8])> = files.iter().map(|(n, d)| (n.clone(), d.as_slice())).collect();
        fs.reset();
        let backed = back_up_in(&fs, &cat, "/bk".as_ref(), &given, &[], later, &Origin::Save).unwrap();
        assert!(backed.iter().all(|b| !b.made), "{backed:?}");
        assert_eq!((in_bk("read"), in_bk("read_many")), (0, 1), "{:?}", fs.log());
    }

    /// Whether the newest set holds the same files is told by name: the same names and
    /// bytes in any order are the same, the same bytes under another name are not.
    #[test]
    fn the_same_set_is_told_by_name_not_position() {
        let cat = tst_catalog();
        let reversed: Vec<(Kind, Shape)> = cat.iter().rev().copied().collect();
        let fs = MemFs::new();
        tst_game(&fs, Path::new("/game"), "one");
        take_snapshot_in(&fs, &cat, "/game".as_ref(), "/bk".as_ref(), now(), &Origin::Save).unwrap();
        let again = take_snapshot_in(&fs, &reversed, "/game".as_ref(), "/bk".as_ref(), now() + chrono::Duration::hours(1), &Origin::Save).unwrap();
        assert!(again.iter().all(|b| !b.made), "{again:?}");
        assert!(norm(&again[0].path).ends_with("/2026-12-02_19-54-32Z/Tst/a.json"), "in the order read: {again:?}");
        // As many files, the same bytes, one of another name: a new set.
        let b = fs.get("/game/Tst/b.json").unwrap();
        fs.remove("/game/Tst/b.json");
        fs.put("/game/Tst/c.json", &b);
        let made = take_snapshot_in(&fs, &cat, "/game".as_ref(), "/bk".as_ref(), now() + chrono::Duration::hours(2), &Origin::Save).unwrap();
        assert!(made.iter().all(|b| b.made), "{made:?}");
        assert_eq!(tst_sets(&fs, &cat, "/bk".as_ref()).len(), 2);
    }

    /// A set whose nested file can't be written (or whose kind's folder can't be made)
    /// leaves nothing: no set, no temporary folder, no subfolder.
    #[test]
    fn a_set_failing_on_a_nested_file_leaves_nothing() {
        let cat = tst_catalog();
        for blocked in ["Tst/b.json", "Tst"] {
            let fs = MemFs::new();
            tst_game(&fs, Path::new("/game"), "one");
            fs.put("/bk/2026-12-01_10-00-00Z/entryswaps.dat", b"old");
            fs.fail_writes_under(&format!("/bk/.2026-12-02_19-54-32Z.osrs-tmp/{blocked}"));
            assert!(take_snapshot_in(&fs, &cat, "/game".as_ref(), "/bk".as_ref(), now(), &Origin::Save).is_err(), "{blocked}");
            assert_eq!(under_bk(&fs), ["/bk/2026-12-01_10-00-00Z/", "/bk/2026-12-01_10-00-00Z/entryswaps.dat"], "{blocked}");
            assert!(fs.paths().iter().all(|p| !p.contains(".osrs-tmp")) && !fs.is_dir("/bk/.2026-12-02_19-54-32Z.osrs-tmp".as_ref()).unwrap(), "{blocked}");
        }
        // A kind's folder made though its making failed: removed too.
        let mem = MemFs::new();
        tst_game(&mem, Path::new("/game"), "one");
        let fs = LandsThenFails { fs: mem, dir_lands: Some("/bk/.2026-12-02_19-54-32Z.osrs-tmp/Tst"), ..LandsThenFails::default() };
        assert!(take_snapshot_in(&fs, &cat, "/game".as_ref(), "/bk".as_ref(), now(), &Origin::Save).is_err());
        assert!(!fs.fs.is_dir("/bk/.2026-12-02_19-54-32Z.osrs-tmp".as_ref()).unwrap(), "{:?}", fs.fs.list_dir("/bk".as_ref()));
        // A write that lands and then fails, on the nested file: nothing either.
        let mem = MemFs::new();
        tst_game(&mem, Path::new("/game"), "one");
        let fs = LandsThenFails { fs: mem, landed: PathBuf::from("/bk/.2026-12-02_19-54-32Z.osrs-tmp/Tst/a.json"), ..LandsThenFails::default() };
        assert!(take_snapshot_in(&fs, &cat, "/game".as_ref(), "/bk".as_ref(), now(), &Origin::Save).is_err());
        assert!(fs.fs.paths().iter().all(|p| !p.starts_with("/bk/")), "{:?}", fs.fs.paths());
        assert!(!fs.fs.is_dir("/bk/.2026-12-02_19-54-32Z.osrs-tmp".as_ref()).unwrap());
    }

    /// A leftover temporary folder with a kind's folder in it: one marked complete is
    /// finished with its nested files (others in it go), one not marked is removed whole,
    /// its subfolder too.
    #[test]
    fn a_leftover_temporary_folder_with_a_kinds_folder_is_settled() {
        let cat = tst_catalog();
        let fs = MemFs::new();
        let (done, half) = (".2026-12-01_10-00-00Z.osrs-tmp", ".2026-12-01_11-00-00Z.osrs-tmp");
        for t in [done, half] {
            fs.put(&format!("/bk/{t}/Tst/a.json"), b"landed");
            fs.put(&format!("/bk/{t}/Tst/a.json.osrs-tmp.12"), b"half");
            fs.set_modified(&format!("/bk/{t}"), SystemTime::from(now()) - STALE_TMP_AGE);
        }
        fs.put(&format!("/bk/{done}/{SET_COMPLETE}"), b"");
        tst_game(&fs, Path::new("/game"), "x");
        take_snapshot_in(&fs, &cat, "/game".as_ref(), "/bk".as_ref(), now(), &Origin::Save).unwrap();
        let mut left: Vec<String> = fs.paths().into_iter().filter(|p| p.starts_with("/bk/2026-12-01")).collect();
        left.sort();
        assert_eq!(left, [format!("/bk/2026-12-01_10-00-00Z/{SET_COMPLETE}"), "/bk/2026-12-01_10-00-00Z/Tst/a.json".to_string()]);
        assert!(!fs.is_dir(&Path::new("/bk").join(half)).unwrap(), "the unmarked one removed whole");
        assert!(fs.paths().iter().all(|p| !p.contains(half)));
        let names: Vec<String> = tst_sets(&fs, &cat, "/bk".as_ref()).iter().map(|s| s.dir.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["2026-12-02_19-54-32Z", "2026-12-01_10-00-00Z"]);
    }

    // ---- An empty folder kind (Highlights) ----

    /// The three game files' kinds, as a version before Highlights has them.
    fn old_catalog() -> Vec<(Kind, Shape)> {
        FileKind::ALL.iter().map(|k| (Kind::from(*k), Kind::from(*k).shape())).collect()
    }

    /// The three game files' kinds and Highlights.
    fn hl_catalog() -> Vec<(Kind, Shape)> {
        let mut cat = old_catalog();
        cat.push((Kind::Highlights, Kind::Highlights.shape()));
        cat
    }

    fn kinds_of(cat: &Catalog) -> Vec<Kind> {
        cat.iter().map(|(k, _)| *k).collect()
    }

    /// A game without highlights (no `Highlights/`, or an empty one) is snapshotted with
    /// an empty `Highlights/` folder: the set records the kind as having none. The same
    /// game again makes no set, whether its folder is missing or empty.
    #[test]
    fn snapshot_records_no_highlights_as_empty_folder() {
        let cat = hl_catalog();
        let fs = MemFs::new();
        game(&fs, "one");
        let made = take_snapshot_in(&fs, &cat, "/game".as_ref(), "/bk".as_ref(), now(), &Origin::Save).unwrap();
        assert_eq!(made.len(), 3);
        assert!(made.iter().all(|b| b.made), "{made:?}");
        assert!(fs.is_dir("/bk/2026-12-02_19-54-32Z/Highlights".as_ref()).unwrap(), "{:?}", under_bk(&fs));
        assert!(fs.paths().iter().all(|p| !p.contains("/Highlights/")), "nothing in it");
        let sets = tst_sets(&fs, &cat, "/bk".as_ref());
        assert_eq!(sets.len(), 1);
        assert_eq!(sets[0].recorded, kinds_of(&cat));
        assert_eq!(sets[0].files.len(), 3);
        let again = take_snapshot_in(&fs, &cat, "/game".as_ref(), "/bk".as_ref(), now() + chrono::Duration::hours(1), &Origin::Save).unwrap();
        assert!(again.iter().all(|b| !b.made), "{again:?}");
        fs.mkdir("/game/Highlights");
        let again = take_snapshot_in(&fs, &cat, "/game".as_ref(), "/bk".as_ref(), now() + chrono::Duration::hours(2), &Origin::Save).unwrap();
        assert!(again.iter().all(|b| !b.made), "an empty folder is none too: {again:?}");
        assert_eq!(tst_sets(&fs, &cat, "/bk".as_ref()).len(), 1);
        // No file at all: no set.
        let empty = MemFs::new();
        empty.mkdir("/game/Highlights");
        assert_eq!(take_snapshot_in(&empty, &cat, "/game".as_ref(), "/bk".as_ref(), now(), &Origin::Save).unwrap(), []);
        assert!(under_bk(&empty).is_empty());
    }

    /// A set made before Highlights travelled (no `Highlights/` in it) doesn't record the
    /// kind: it was not backed up.
    #[test]
    fn old_set_without_folder_is_not_recorded() {
        let cat = hl_catalog();
        let fs = MemFs::new();
        for k in FileKind::ALL {
            fs.put(&format!("/bk/2026-12-01_10-00-00Z/{}", k.file_name()), b"x");
        }
        fs.put(&format!("/bk/2026-12-01_10-00-00Z/{SET_COMPLETE}"), b"");
        let sets = tst_sets(&fs, &cat, "/bk".as_ref());
        assert_eq!(sets.len(), 1);
        assert_eq!(sets[0].recorded, kinds_of(&old_catalog()));
    }

    /// The newest set holding the same files but not recording Highlights (made before
    /// they travelled) is not the same: a snapshot makes a set that records them.
    #[test]
    fn newest_set_without_kind_is_not_same() {
        let cat = hl_catalog();
        let fs = MemFs::new();
        game(&fs, "one");
        take_snapshot_in(&fs, &old_catalog(), "/game".as_ref(), "/bk".as_ref(), now(), &Origin::Save).unwrap();
        let made = take_snapshot_in(&fs, &cat, "/game".as_ref(), "/bk".as_ref(), now() + chrono::Duration::hours(1), &Origin::Save).unwrap();
        assert!(made.iter().all(|b| b.made), "{made:?}");
        let sets = tst_sets(&fs, &cat, "/bk".as_ref());
        assert_eq!(sets.iter().map(|s| s.recorded.clone()).collect::<Vec<_>>(), [kinds_of(&cat), kinds_of(&old_catalog())]);
    }

    /// Highlights the game rewrote in another order (the same tags) are the same: neither a
    /// snapshot nor a backup of the kind makes a set.
    #[test]
    fn reordered_highlights_make_no_new_set() {
        let cat = hl_catalog();
        let fs = MemFs::new();
        game(&fs, "one");
        fs.put("/game/Highlights/groups_hl.json", br#"{"5":["2|Man|Talk-to","1|Guard|Attack"],"6":["x"]}"#);
        fs.put("/game/Highlights/12850_thl.json", br#"{"a":["1"]}"#);
        let first = take_snapshot_in(&fs, &cat, "/game".as_ref(), "/bk".as_ref(), now(), &Origin::Save).unwrap();
        assert_eq!(first.len(), 5);
        fs.put("/game/Highlights/groups_hl.json", br#"{ "6": ["x"], "5": ["1|Guard|Attack", "2|Man|Talk-to"] }"#);
        let again = take_snapshot_in(&fs, &cat, "/game".as_ref(), "/bk".as_ref(), now() + chrono::Duration::hours(1), &Origin::Save).unwrap();
        assert!(again.iter().all(|b| !b.made), "{again:?}");
        let files: Vec<(RelName, Vec<u8>)> = crate::kind::read_set(&fs, &Kind::Highlights.shape(), "/game".as_ref()).unwrap().into_iter().collect();
        let given: Vec<(RelName, &[u8])> = files.iter().map(|(n, d)| (n.clone(), d.as_slice())).collect();
        let backed = back_up_in(&fs, &cat, "/bk".as_ref(), &given, &[], now() + chrono::Duration::hours(2), &Origin::Save).unwrap();
        assert!(backed.iter().all(|b| !b.made), "{backed:?}");
        assert_eq!(tst_sets(&fs, &cat, "/bk".as_ref()).len(), 1);
        // A tag really changed: a new set.
        fs.put("/game/Highlights/groups_hl.json", br#"{"6":["x","y"],"5":["1|Guard|Attack","2|Man|Talk-to"]}"#);
        let changed = take_snapshot_in(&fs, &cat, "/game".as_ref(), "/bk".as_ref(), now() + chrono::Duration::hours(3), &Origin::Save).unwrap();
        assert!(changed.iter().all(|b| b.made), "{changed:?}");
    }

    /// A set narrowed to some of its files ([`BackupSet::with_files`]) records a one-file
    /// kind whose file it keeps, and a folder kind only when it keeps every one of that
    /// kind's files of the set, at least one: a part of the kind, the kind with none, or a
    /// file of it from another set records nothing of it.
    #[test]
    fn narrowed_set_drops_partial_or_empty_folder_kind() {
        let (es, hl) = (Kind::from(FileKind::EntrySwaps), Kind::Highlights);
        let file = |kind: Kind, set: &str, name: &str| BackupFile { kind, name: rel(name), path: rel(name).path_in(&Path::new("/bk").join(set)), size: 1 };
        let set = |files: Vec<BackupFile>, recorded: Vec<Kind>| BackupSet { at: now(), round: 1, dir: PathBuf::from("/bk/s"), origin: None, markers: Vec::new(), files, recorded };
        let (e, a, b) = (file(es, "s", "entryswaps.dat"), file(hl, "s", "Highlights/a.json"), file(hl, "s", "Highlights/b.json"));
        let whole = set(vec![e.clone(), a.clone(), b.clone()], vec![es, hl]);
        let narrowed = |files: Vec<BackupFile>| {
            let n = whole.with_files(files.clone());
            assert_eq!(n.files, files);
            assert_eq!((n.at, n.round, &n.dir), (whole.at, whole.round, &whole.dir));
            n.recorded
        };
        assert_eq!(narrowed(vec![e.clone(), a.clone(), b.clone()]), [es, hl]);
        assert_eq!(narrowed(vec![a.clone(), b.clone()]), [hl]);
        assert_eq!(narrowed(vec![e.clone(), a.clone()]), [es], "part of the kind");
        assert_eq!(narrowed(vec![e.clone()]), [es], "none of the kind");
        assert_eq!(narrowed(vec![]), Vec::<Kind>::new());
        let elsewhere = file(hl, "t", "Highlights/b.json");
        assert_eq!(narrowed(vec![e.clone(), a.clone(), elsewhere]), [es], "a file of the kind from another set");
        // The kind recorded with no files: never recorded once narrowed.
        let empty = set(vec![e.clone()], vec![es, hl]);
        assert_eq!(empty.with_files(vec![e.clone()]).recorded, [es]);
        // A kind the set doesn't record isn't recorded by narrowing.
        let unrecorded = set(vec![e.clone(), a.clone(), b.clone()], vec![es]);
        assert_eq!(unrecorded.with_files(vec![a.clone(), b.clone()]).recorded, Vec::<Kind>::new());
    }

    /// A set folder holding no file of a kind is listed only with its completion mark (and
    /// a kind's folder): what a prune left behind (the mark goes with the files) is no set,
    /// so it can never stand for "no highlights". A folder kind's folder records the kind
    /// only in a set marked complete or still holding a game file: the files of a set a
    /// prune left half way (its mark and game files gone first) record nothing.
    #[test]
    fn half_pruned_leftover_without_complete_mark_not_listed_when_empty() {
        let cat = hl_catalog();
        let fs = MemFs::new();
        fs.mkdir("/bk/2026-12-01_10-00-00Z/Highlights");
        fs.mkdir("/bk/2026-12-02_10-00-00Z/Highlights");
        fs.put(&format!("/bk/2026-12-02_10-00-00Z/{SET_COMPLETE}"), b"");
        fs.put("/bk/2026-12-03_10-00-00Z/Highlights/a.json", b"{}");
        fs.put("/bk/2026-12-04_10-00-00Z/Highlights/a.json", b"{}");
        fs.put("/bk/2026-12-04_10-00-00Z/entryswaps.dat", b"e");
        fs.put(&format!("/bk/2026-12-05_10-00-00Z/{SET_COMPLETE}"), b"");
        let sets = tst_sets(&fs, &cat, "/bk".as_ref());
        let got: Vec<(String, Vec<Kind>, usize)> = sets.iter().map(|s| (s.dir.file_name().unwrap().to_string_lossy().into_owned(), s.recorded.clone(), s.files.len())).collect();
        let es = Kind::from(FileKind::EntrySwaps);
        assert_eq!(
            got,
            [
                ("2026-12-04_10-00-00Z".to_string(), vec![es, Kind::Highlights], 2),
                ("2026-12-03_10-00-00Z".to_string(), vec![], 1),
                ("2026-12-02_10-00-00Z".to_string(), vec![Kind::Highlights], 0),
            ]
        );
        // An older version lists none of the folder-only ones.
        assert_eq!(tst_sets(&fs, &old_catalog(), "/bk".as_ref()).iter().map(|s| s.files.len()).collect::<Vec<_>>(), [1]);
    }
}
