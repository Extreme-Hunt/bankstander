use crate::backup::BackupSet;
use crate::fs::Fs;
use crate::kind::{Kind, RelName};
use crate::layout::{AccountId, Layout};
use crate::ops::{check_closed, discovered_or_why, kind_damage, unusable_text, write_to_game, GameFile};
use crate::versions::Versions;
use crate::report::{shown, why, End, Refused, Report};
use chrono::{DateTime, Utc};
use std::path::{Path, PathBuf};

/// Checks that `set` is a set of `a`'s own backups: each file at its name in a set's
/// folder directly in `osrs_backups/<key>/` (see `backup::parse_backup_path`), a file of
/// its kind, each name once, at least one (or none, recording a folder kind that had
/// none: see [`check_set_in`]). The files may be of different sets: a save's
/// restore point mixes the backups it made with one already there (older) for a file
/// whose bytes it held.
fn check_set(l: &Layout, a: &AccountId, set: &BackupSet) -> Result<(), Refused> {
    check_set_in(&crate::backup::catalog(), l, a, set)
}

/// [`check_set`], of the kinds `cat`. A set holding no file passes when it records a
/// folder kind (with none, [`BackupSet::recorded`]) and its own folder is a set's folder
/// directly in `osrs_backups/<key>/`. Each kind it records is one of `cat`'s, a folder
/// kind's files all in one set's folder (a set holds such a kind whole), none of them
/// needing the set's own folder.
fn check_set_in(cat: &crate::backup::Catalog, l: &Layout, a: &AccountId, set: &BackupSet) -> Result<(), Refused> {
    let dir = l.backup_dir_for(a);
    let folder_kind = |k: &Kind| cat.iter().any(|(c, s)| c == k && matches!(s, crate::kind::Shape::Folder { .. }));
    if set.files.is_empty() && !set.recorded.iter().any(folder_kind) {
        return Err(Refused::BadPath(dir));
    }
    for (i, f) in set.files.iter().enumerate() {
        let folder = crate::backup::set_folder_of(&f.path, &f.name);
        let ok = folder.as_deref().and_then(Path::parent) == Some(dir.as_path())
            && crate::backup::parse_backup_path_in(cat, &f.path).is_some_and(|(k, n, _, _)| k == f.kind && n == f.name)
            && !set.files[..i].iter().any(|g| g.name == f.name);
        if !ok {
            return Err(Refused::BadPath(f.path.clone()));
        }
    }
    let own_folder = set.dir.parent() == Some(dir.as_path()) && set.dir.file_name().and_then(|n| n.to_str()).and_then(crate::backup::parse_backup_folder).is_some();
    for kind in &set.recorded {
        let mut files = set.files.iter().filter(|f| f.kind == *kind);
        match (cat.iter().find(|(k, _)| k == kind).map(|(_, s)| s), files.next()) {
            // A one-file kind narrowed away (a restore point keeps its set's kinds) is
            // nothing to restore.
            (Some(crate::kind::Shape::One(_)), _) => {}
            (Some(crate::kind::Shape::Folder { .. }), None) if own_folder => {}
            (Some(crate::kind::Shape::Folder { .. }), Some(first)) => {
                let folder = crate::backup::set_folder_of(&first.path, &first.name);
                if let Some(f) = files.find(|f| crate::backup::set_folder_of(&f.path, &f.name) != folder) {
                    return Err(Refused::BadPath(f.path.clone()));
                }
            }
            _ => return Err(Refused::BadPath(set.dir.clone())),
        }
    }
    Ok(())
}

/// The files of `set` whose kind is in `only`: each one's kind, name and where its backup is.
/// A folder kind's only from a set that records it (holds it whole): never part of one.
fn game_files<'a>(set: &'a BackupSet, only: &'a [Kind]) -> impl Iterator<Item = (Kind, &'a RelName, &'a PathBuf)> + 'a {
    set.files.iter().filter(move |f| only.contains(&f.kind) && (f.kind.single().is_some() || set.recorded.contains(&f.kind))).map(|f| (f.kind, &f.name, &f.path))
}

/// The folder kinds of `only` that `set` records: each restored exactly ("none"
/// included), its game files the set lacks removed. A set that doesn't record one (made
/// before it was carried) leaves it alone.
fn exact_kinds(set: &BackupSet, only: &[Kind]) -> Vec<Kind> {
    Kind::ALL.iter().copied().filter(|k| k.single().is_none() && only.contains(k) && set.recorded.contains(k)).collect()
}

/// Why `data`, the backup of `name`, a file of `kind`, looks damaged at rest (see
/// `ops::kind_damage`).
fn damaged(kind: Kind, name: &RelName, data: &[u8]) -> Option<String> {
    kind_damage(kind, name, data, true)
}

/// Lists again each folder kind of `exact` in the set folder its files are in (`set`'s
/// own when it has none of them: a restore point's files may be in another set's), and
/// refuses unless it holds exactly the files `set` lists of it: a set folder changed
/// since it was listed, gone, or that can't be read restores nothing of it (an exact
/// restore would remove the game's files on that word).
fn check_listed(fs: &dyn Fs, set: &BackupSet, exact: &[Kind]) -> Result<(), Refused> {
    for &kind in exact {
        let files: Vec<&crate::backup::BackupFile> = set.files.iter().filter(|f| f.kind == kind).collect();
        let folder = match files.first() {
            Some(f) => crate::backup::set_folder_of(&f.path, &f.name).ok_or_else(|| Refused::BadPath(f.path.clone()))?,
            None => set.dir.clone(),
        };
        let mut listed: Vec<&RelName> = files.iter().map(|f| &f.name).collect();
        listed.sort();
        let refused = |why: String| Refused::CheckFailed(format!("The backup's {} in {} {why}; nothing restored", kind.shown(), shown(&folder)));
        match crate::kind::folder_state(fs, &kind.shape(), &folder) {
            Ok(Some(now)) if now.iter().collect::<Vec<_>>() == listed => {}
            Ok(Some(_)) => return Err(refused("changed since it was listed".into())),
            Ok(None) => return Err(refused("is gone".into())),
            Err(e) => return Err(refused(format!("could not be read: {}", why(&e)))),
        }
    }
    Ok(())
}

/// Restores `set`, backups of `a`'s game files, into `a`'s game folder: the set's bytes
/// are written straight to the game files of the set's kinds (each game file backed up
/// first), and `a`'s copy in `current/<key>/` is brought in line for those kinds only
/// (see `ops::write_to_game`). No other file of the game or the copy is read or written:
/// the copy mirrors only the kinds last written through it, so it is never pushed.
///
/// Refused before anything is written while the game runs (or without root), for an
/// account with no game folder (`UnknownAccount`: there is nothing to restore into; a
/// failed line when its place couldn't be listed), and
/// when `set` isn't `a`'s own backups (see `check_set`). Every backup in the set is read,
/// and checked to look whole (see `ops::looks_damaged_at_rest`: nothing writes a backup,
/// and the game is closed), before anything is written: a failed
/// read or a damaged backup writes nothing. So does a backup, or a game file it would
/// write over, in a version `ok` doesn't allow (see `Versions::check`); a backup in
/// another version than its game file is restored (it is the account's own earlier
/// file). Backup retention prunes afterwards, keeping the set it restored from however
/// old.
///
/// A folder kind the set records (see [`BackupSet::recorded`]) is restored exactly: its
/// game files written as the set holds them and those the set lacks removed (all of
/// them for a set that recorded none), after the snapshot, and the copy brought in line
/// the same way. Its set folder is listed again first, and anything but the files the
/// set lists refuses the restore (see `check_listed`). A set that doesn't record the kind
/// (made before it was carried) leaves the game's files of it alone.
pub fn restore_to_game(fs: &dyn Fs, l: &Layout, a: &AccountId, set: &BackupSet, now: DateTime<Utc>, ok: &Versions) -> Result<Report, Refused> {
    // The kinds it holds files of or records, each once, in `Kind::ALL` order.
    let all: Vec<Kind> = Kind::ALL.iter().copied().filter(|k| set.files.iter().any(|f| f.kind == *k) || set.recorded.contains(k)).collect();
    restore_kinds_to_game(fs, l, a, set, &all, now, ok)
}

/// [`restore_to_game`] of only the files of `set` whose kind is in `only` (refused, with
/// nothing written, when none is, and no folder kind it records is). Retention still keeps the whole set: a file left out now
/// can be restored later, however old the set.
pub fn restore_kinds_to_game(fs: &dyn Fs, l: &Layout, a: &AccountId, set: &BackupSet, only: &[Kind], now: DateTime<Utc>, ok: &Versions) -> Result<Report, Refused> {
    check_closed(fs)?;
    let mut rep = Report::default();
    if let Err(why) = discovered_or_why(&crate::accounts::discover(fs, l), a, "restored")? {
        rep.fail(why);
        return Ok(rep);
    }
    check_set(l, a, set)?;
    let exact = exact_kinds(set, only);
    if game_files(set, only).next().is_none() && exact.is_empty() {
        return Err(Refused::CheckFailed("No file of the backup set was chosen; nothing restored".into()));
    }
    check_listed(fs, set, &exact)?;
    let mut read = Vec::new();
    // A folder kind's files in one batch.
    let folder: Vec<PathBuf> = game_files(set, only).filter(|(k, ..)| k.single().is_none()).map(|(_, _, src)| src.to_path_buf()).collect();
    let mut folder_read = if folder.is_empty() { Vec::new() } else { fs.read_many(&folder) }.into_iter();
    for (kind, name, src) in game_files(set, only) {
        let got = if kind.single().is_none() { folder_read.next().unwrap_or_else(|| Err(std::io::Error::other("no answer"))) } else { fs.read(src) };
        match got {
            Ok(d) => match damaged(kind, name, &d) {
                Some(how) => {
                    rep.fail(format!("{} looks damaged ({how}); nothing restored", shown(src)));
                    return Ok(rep);
                }
                None => match ok.check_kind(kind, &d) {
                    Err(u) => {
                        rep.fail(format!("{} {}; nothing restored", shown(src), unusable_text(&u)));
                        return Ok(rep);
                    }
                    Ok(()) => read.push((kind, name, src, d)),
                },
            },
            Err(e) => {
                rep.fail(format!("Could not read {}: {}; nothing restored", shown(src), why(&e)));
                return Ok(rep);
            }
        }
    }
    // A game file in a version it may not be read in is never written over (a folder
    // kind's files have no version).
    if let Some(base) = a.base(l) {
        for (kind, name, _, _) in read.iter().filter(|(k, ..)| k.single().is_some()) {
            let game = name.path_in(&base);
            let Ok(d) = fs.read(&game) else { continue };
            if damaged(*kind, name, &d).is_some() {
                continue;
            }
            if let Err(u) = ok.check_kind(*kind, &d) {
                rep.fail(format!("The game's {} {}; nothing restored", shown(&game), unusable_text(&u)));
                return Ok(rep);
            }
        }
    }
    let files: Vec<GameFile> = read.iter().map(|(_, name, src, d)| ((*name).clone(), End::File(src.to_path_buf()), d.as_slice())).collect();
    write_to_game(fs, l, a, &files, &exact, now, crate::versions::VersionRule::MayChange, &crate::backup::Origin::Restore(set.at), &mut rep)?;
    let source: Vec<PathBuf> = set.files.iter().map(|f| f.path.clone()).collect();
    crate::retention::after_keeping(fs, l, &mut rep, &source);
    Ok(rep)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::accounts::tests::{a, bytes, c, cur_file, game_file, now, seed_current, seeded, SYNC};
    use crate::fs::MemFs;
    use crate::layout::{FileKind, Place};
    use crate::ops::tests::*;
    use crate::report::{ReportLine, Subject};

    // ---- Restore an account's game files from its backups ----

    /// The instant a set folder's name `s` says: `YYYY-MM-DD_HH-MM-SSZ` (UTC).
    pub(crate) fn at(s: &str) -> DateTime<Utc> {
        crate::backup::parse_backup_folder(s).unwrap().0
    }

    /// `a`'s backups of entryswaps.dat and preferences2.dat made at `ts`.
    pub(crate) fn put_set(fs: &MemFs, a: &AccountId, ts: &str, tag: &str) {
        for k in [FileKind::EntrySwaps, FileKind::Preferences2] {
            fs.put(&format!("{}{ts}/{}", backups(a), k.file_name()), &bytes(tag, a, k));
        }
    }

    pub(crate) fn set_at(fs: &MemFs, l: &Layout, a: &AccountId, ts: &str) -> crate::backup::BackupSet {
        crate::backup::list_backups(fs, l, a).into_iter().find(|s| s.at == at(ts) && s.round == 1).expect("the set")
    }

    /// The files outside the sync folder: the game's.
    fn game(fs: &MemFs) -> Vec<(String, Option<Vec<u8>>)> {
        snapshot(fs).into_iter().filter(|(p, _)| !p.starts_with(SYNC)).collect()
    }

    #[test]
    fn restore_to_game_refuses_while_running() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "cur");
        put_set(&fs, &a(), "2026-12-01_12-00-00Z", "bk");
        let set = set_at(&fs, &l, &a(), "2026-12-01_12-00-00Z");
        let before = snapshot(&fs);
        fs.set_running(true);
        assert_eq!(restore_to_game(&fs, &l, &a(), &set, now(), &crate::Versions::default()), Err(Refused::GameRunning));
        assert_eq!(before, snapshot(&fs), "nothing under current/ or the game folder changed");
    }

    /// A backup, or a game file it would write over, in a version bankstander doesn't
    /// know: nothing is restored until that version is accepted. A backup of another
    /// version than the game's file is restored: it is the account's own earlier file.
    #[test]
    fn restore_to_game_needs_an_unknown_version_accepted() {
        let k = FileKind::Preferences2;
        let six = {
            let mut v = Versions::default();
            v.insert(crate::Format::Prefs, "6");
            v
        };
        let v6 = |b: Vec<u8>| [&[6u8][..], &b[1..]].concat();
        let (fs, l) = seeded();
        seed_current(&fs, &l, "cur");
        put_set(&fs, &a(), "2026-12-01_12-00-00Z", "bk");
        let backup = format!("{}2026-12-01_12-00-00Z/preferences2.dat", backups(&a()));
        fs.put(&backup, &v6(bytes("bk", &a(), k)));
        let set = set_at(&fs, &l, &a(), "2026-12-01_12-00-00Z");
        let before = game(&fs);
        let rep = restore_to_game(&fs, &l, &a(), &set, now(), &Versions::default()).unwrap();
        let p = shown(&set.files.iter().find(|f| f.kind == k.into()).unwrap().path);
        assert_eq!(fail_texts(&rep), [format!("{p} is version 6, not accepted for editing yet; nothing restored")]);
        assert_eq!(game(&fs), before, "nothing restored");
        // Accepted: restored over the game's version 5.
        let rep = restore_to_game(&fs, &l, &a(), &set, now(), &six).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        assert_eq!(fs.get(&game_file(&l, &a(), k)).unwrap(), v6(bytes("bk", &a(), k)));
        // The game's file version 6, the backup version 5: only once 6 is accepted.
        fs.put(&backup, &bytes("bk", &a(), k));
        let before = game(&fs);
        let rep = restore_to_game(&fs, &l, &a(), &set, now() + chrono::Duration::minutes(1), &Versions::default()).unwrap();
        let g = shown(&a().base(&l).unwrap().join(k.file_name()));
        assert_eq!(fail_texts(&rep), [format!("The game's {g} is version 6, not accepted for editing yet; nothing restored")]);
        assert_eq!(game(&fs), before, "nothing restored");
        let rep = restore_to_game(&fs, &l, &a(), &set, now() + chrono::Duration::minutes(1), &six).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        assert_eq!(fs.get(&game_file(&l, &a(), k)).unwrap(), bytes("bk", &a(), k));
    }

    /// A restore may change a file's version: it writes the account's own earlier file
    /// (here a version-1 swap file over the game's accepted version 2).
    #[test]
    fn restore_may_change_the_version() {
        let k = FileKind::EntrySwaps;
        let (fs, l) = seeded();
        seed_current(&fs, &l, "cur");
        put_set(&fs, &a(), "2026-12-01_12-00-00Z", "bk");
        fs.put(&game_file(&l, &a(), k), b"2\nBank,Withdraw-1\n");
        let set = set_at(&fs, &l, &a(), "2026-12-01_12-00-00Z");
        let mut two = Versions::default();
        two.insert(crate::Format::Swaps, "2");
        let rep = restore_to_game(&fs, &l, &a(), &set, now(), &two).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        assert_eq!(fs.get(&game_file(&l, &a(), k)).unwrap(), bytes("bk", &a(), k));
    }

    /// A restore whose account listing failed says so: logging in is not the problem.
    #[test]
    fn restore_reports_a_failed_listing() {
        let (fs, l) = seeded();
        put_set(&fs, &a(), "2026-12-01_12-00-00Z", "bk");
        let set = set_at(&fs, &l, &a(), "2026-12-01_12-00-00Z");
        let before = snapshot(&fs);
        fs.fail_reads_under(&crate::accounts::tests::norm(&l.u0_users));
        let rep = restore_to_game(&fs, &l, &a(), &set, now(), &Versions::default()).unwrap();
        let bad = fail_texts(&rep);
        assert_eq!(bad.len(), 1, "{bad:#?}");
        assert!(bad[0].starts_with("Could not read the accounts on") && bad[0].contains("nothing was restored") && !bad[0].contains("log in"), "{bad:#?}");
        assert_eq!(snapshot(&fs), before);
    }

    #[test]
    fn restore_to_game_writes_the_backup_into_the_game() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "cur");
        put_set(&fs, &a(), "2026-12-01_12-00-00Z", "bk");
        let set = set_at(&fs, &l, &a(), "2026-12-01_12-00-00Z");
        let rep = restore_to_game(&fs, &l, &a(), &set, now(), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        for k in [FileKind::EntrySwaps, FileKind::Preferences2] {
            assert_eq!(fs.get(&game_file(&l, &a(), k)).unwrap(), bytes("bk", &a(), k), "{k:?}");
            assert_eq!(fs.get(&cur_file(&l, &a(), k)).unwrap(), bytes("bk", &a(), k), "{k:?}: the copy in line");
        }
        // A kind not in the set is left alone, in the game and in the copy.
        assert_eq!(fs.get(&game_file(&l, &a(), FileKind::EntrySwapsAlt)).unwrap(), bytes("game", &a(), FileKind::EntrySwapsAlt));
        assert_eq!(fs.get(&cur_file(&l, &a(), FileKind::EntrySwapsAlt)).unwrap(), bytes("cur", &a(), FileKind::EntrySwapsAlt));
        // Backed up first: the game's files (the copy is brought in line without a backup).
        let dir = backups(&a());
        assert_eq!(fs.get(&format!("{dir}2026-12-03_10-00-00Z/entryswaps.dat")).unwrap(), bytes("game", &a(), FileKind::EntrySwaps));
        assert!(fs.get(&format!("{dir}2026-12-03_10-00-00Z_2/entryswaps.dat")).is_none(), "no backup of the copy");
        // The report names the backup as the source of each game file.
        let from_set = |x: &ReportLine| matches!(&x.subject, Some(Subject::Copied { from: End::File(p), to: End::Game { .. } }) if set.files.iter().any(|f| f.path == *p));
        assert_eq!(rep.lines.iter().filter(|x| from_set(x)).count(), 2, "{:#?}", rep.lines);
        // The set it restored from is kept.
        for p in set.files.iter().map(|f| &f.path) {
            assert!(fs.get(&p.to_string_lossy().replace('\\', "/")).is_some());
        }
    }

    /// The copy mirrors only the kinds last written through it: a restore writes the set's
    /// kinds and nothing else, to the game and to the copy. Here the copy lacks
    /// preferences2.dat and holds a stale entryswapsalt.dat, neither in the set.
    #[test]
    fn restore_to_game_writes_only_the_sets_kinds() {
        let (fs, l) = seeded();
        fs.put(&cur_file(&l, &a(), FileKind::EntrySwapsAlt), &bytes("stale", &a(), FileKind::EntrySwapsAlt));
        let stem = FileKind::EntrySwaps.file_name().trim_end_matches(".dat");
        fs.put(&format!("{}2026-12-01_12-00-00Z/{stem}.dat", backups(&a())), &bytes("bk", &a(), FileKind::EntrySwaps));
        let set = set_at(&fs, &l, &a(), "2026-12-01_12-00-00Z");
        assert_eq!(set.files.len(), 1);
        let rep = restore_to_game(&fs, &l, &a(), &set, now(), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        // The game: the set's kind restored, the others as the game had them.
        assert_eq!(fs.get(&game_file(&l, &a(), FileKind::EntrySwaps)).unwrap(), bytes("bk", &a(), FileKind::EntrySwaps));
        assert_eq!(fs.get(&game_file(&l, &a(), FileKind::EntrySwapsAlt)).unwrap(), bytes("game", &a(), FileKind::EntrySwapsAlt));
        assert_eq!(fs.get(&game_file(&l, &a(), FileKind::Preferences2)).unwrap(), bytes("game", &a(), FileKind::Preferences2));
        // The copy: the set's kind brought in line, the others left as they were.
        assert_eq!(fs.get(&cur_file(&l, &a(), FileKind::EntrySwaps)).unwrap(), bytes("bk", &a(), FileKind::EntrySwaps));
        assert_eq!(fs.get(&cur_file(&l, &a(), FileKind::EntrySwapsAlt)).unwrap(), bytes("stale", &a(), FileKind::EntrySwapsAlt));
        assert_eq!(fs.get(&cur_file(&l, &a(), FileKind::Preferences2)), None);
        // The game's file was backed up before it was written.
        assert_eq!(fs.get(&format!("{}2026-12-03_10-00-00Z/{stem}.dat", backups(&a()))).unwrap(), bytes("game", &a(), FileKind::EntrySwaps));
    }

    /// Restoring what the game already holds backs up and writes nothing.
    #[test]
    fn restore_twice_makes_no_duplicate_backup() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "cur");
        put_set(&fs, &a(), "2026-12-01_12-00-00Z", "bk");
        let set = set_at(&fs, &l, &a(), "2026-12-01_12-00-00Z");
        assert_eq!(restore_to_game(&fs, &l, &a(), &set, now(), &crate::Versions::default()).unwrap().failures, 0);
        let before = snapshot(&fs);
        let rep = restore_to_game(&fs, &l, &a(), &set, now() + chrono::Duration::seconds(5), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        for f in ["entryswaps.dat", "preferences2.dat"] {
            assert!(rep.lines.iter().any(|x| x.text == format!("Unchanged: {f}")), "{:#?}", rep.lines);
        }
        assert_eq!(before, snapshot(&fs), "nothing written");
    }

    /// A set made in this very second: the backups of this restore take rounds of their own.
    #[test]
    fn restore_backup_name_never_clobbers_existing_backup() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "cur");
        put_set(&fs, &a(), "2026-12-03_10-00-00Z", "bk");
        let set = set_at(&fs, &l, &a(), "2026-12-03_10-00-00Z");
        let rep = restore_to_game(&fs, &l, &a(), &set, now(), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        let dir = backups(&a());
        for k in [FileKind::EntrySwaps, FileKind::Preferences2] {
            let stem = k.file_name().trim_end_matches(".dat");
            assert_eq!(fs.get(&format!("{dir}2026-12-03_10-00-00Z/{stem}.dat")).unwrap(), bytes("bk", &a(), k), "the set is kept");
            assert_eq!(fs.get(&format!("{dir}2026-12-03_10-00-00Z_2/{stem}.dat")).unwrap(), bytes("game", &a(), k), "the game's, a name of its own");
            assert!(fs.get(&format!("{dir}2026-12-03_10-00-00Z_3/{stem}.dat")).is_none(), "no backup of the copy");
            assert_eq!(fs.get(&game_file(&l, &a(), k)).unwrap(), bytes("bk", &a(), k));
        }
    }

    /// The set check goes by name: files from two sets of different names pass (a save's
    /// restore point), one name twice (from two sets) is refused, and so is a file whose
    /// path isn't its name in a set's folder of the account's own.
    #[test]
    fn the_set_check_goes_by_name() {
        let (fs, l) = seeded();
        put_set(&fs, &a(), "2026-12-01_12-00-00Z", "one");
        put_set(&fs, &a(), "2026-12-02_12-00-00Z", "two");
        let (old, new) = (set_at(&fs, &l, &a(), "2026-12-01_12-00-00Z"), set_at(&fs, &l, &a(), "2026-12-02_12-00-00Z"));
        let mut mixed = new.clone();
        mixed.files[1] = old.files[1].clone();
        assert_eq!(check_set(&l, &a(), &mixed), Ok(()));
        let mut twice = new.clone();
        twice.files[1] = old.files[0].clone();
        assert_eq!(check_set(&l, &a(), &twice), Err(Refused::BadPath(old.files[0].path.clone())));
        let mut renamed = new.clone();
        renamed.files[0].name = crate::kind::RelName::of(FileKind::EntrySwapsAlt);
        assert_eq!(check_set(&l, &a(), &renamed), Err(Refused::BadPath(new.files[0].path.clone())), "a name its path doesn't end in");
        let mut nested = new.clone();
        nested.files[0].path = l.backup_dir_for(&a()).join("2026-12-02_12-00-00Z").join("sub").join("entryswaps.dat");
        assert_eq!(check_set(&l, &a(), &nested), Err(Refused::BadPath(nested.files[0].path.clone())), "one folder too deep");
    }

    /// A set may hold no file when it records a kind (a folder kind with none): its folder
    /// must then be a set's folder directly in the account's backups. A folder kind it
    /// records has its files in one set's folder; a kind of no catalog's, or a set
    /// recording nothing and holding nothing, is refused.
    #[test]
    fn the_set_check_takes_a_kind_recorded_without_files() {
        use crate::backup::BackupFile;
        let mut cat: Vec<(Kind, crate::kind::Shape)> = FileKind::ALL.iter().map(|k| (Kind::from(*k), Kind::from(*k).shape())).collect();
        cat.push((Kind::Highlights, Kind::Highlights.shape()));
        let (_, l) = seeded();
        let dir = l.backup_dir_for(&a());
        let (s1, s2) = ("2026-12-01_12-00-00Z", "2026-12-02_12-00-00Z");
        let empty = BackupSet { at: at(s1), round: 1, dir: dir.join(s1), origin: None, markers: Vec::new(), files: Vec::new(), recorded: vec![Kind::Highlights] };
        assert_eq!(check_set_in(&cat, &l, &a(), &empty), Ok(()));
        let mut elsewhere = empty.clone();
        elsewhere.dir = l.backup_dir_for(&c()).join(s1);
        assert_eq!(check_set_in(&cat, &l, &a(), &elsewhere), Err(Refused::BadPath(elsewhere.dir.clone())));
        let mut not_a_set = empty.clone();
        not_a_set.dir = dir.join("notes");
        assert_eq!(check_set_in(&cat, &l, &a(), &not_a_set), Err(Refused::BadPath(not_a_set.dir.clone())));
        let mut nothing = empty.clone();
        nothing.recorded = Vec::new();
        assert_eq!(check_set_in(&cat, &l, &a(), &nothing), Err(Refused::BadPath(dir.clone())));
        let old: Vec<(Kind, crate::kind::Shape)> = cat[..FileKind::ALL.len()].to_vec();
        assert_eq!(check_set_in(&old, &l, &a(), &empty), Err(Refused::BadPath(dir.clone())), "a kind it doesn't know");
        let mut unknown = BackupSet { files: vec![], ..empty.clone() };
        unknown.files.push(crate::backup::BackupFile { kind: FileKind::EntrySwaps.into(), name: RelName::of(FileKind::EntrySwaps), path: dir.join(s1).join("entryswaps.dat"), size: 1 });
        assert_eq!(check_set_in(&old, &l, &a(), &unknown), Err(Refused::BadPath(unknown.dir.clone())), "a kind it doesn't know, beside a file");
        let file = |set: &str, name: &str| {
            let name = RelName::new(name).unwrap();
            BackupFile { kind: Kind::Highlights, path: name.path_in(&dir.join(set)), name, size: 1 }
        };
        let whole = BackupSet { files: vec![file(s1, "Highlights/a.json"), file(s1, "Highlights/b.json")], ..empty.clone() };
        assert_eq!(check_set_in(&cat, &l, &a(), &whole), Ok(()));
        let mut split = whole.clone();
        split.files[1] = file(s2, "Highlights/b.json");
        assert_eq!(check_set_in(&cat, &l, &a(), &split), Err(Refused::BadPath(split.files[1].path.clone())), "the kind from two sets");
        let mut unrecorded = split.clone();
        unrecorded.recorded = Vec::new();
        assert_eq!(check_set_in(&cat, &l, &a(), &unrecorded), Ok(()), "files of a kind it doesn't record");
    }

    #[test]
    fn restore_refuses_files_from_elsewhere() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "cur");
        put_set(&fs, &a(), "2026-12-01_12-00-00Z", "bk");
        let good = set_at(&fs, &l, &a(), "2026-12-01_12-00-00Z");
        let before = snapshot(&fs);
        let with = |p: PathBuf| {
            let mut s = good.clone();
            s.files[0].path = p;
            s
        };
        let other = l.backup_dir_for(&c()).join("2026-12-01_12-00-00Z/entryswaps.dat");
        let renamed = l.backup_dir_for(&a()).join("notes.dat");
        let wrong_kind = l.backup_dir_for(&a()).join("2026-12-01_12-00-00Z/entryswapsalt.dat");
        let game_path = PathBuf::from(game_file(&l, &a(), FileKind::EntrySwaps));
        for bad in [other, renamed, wrong_kind, game_path] {
            assert_eq!(restore_to_game(&fs, &l, &a(), &with(bad.clone()), now(), &crate::Versions::default()), Err(Refused::BadPath(bad.clone())), "{bad:?}");
        }
        let mut twice = good.clone();
        twice.files.push(good.files[0].clone());
        assert!(matches!(restore_to_game(&fs, &l, &a(), &twice, now(), &crate::Versions::default()), Err(Refused::BadPath(_))));
        let mut empty = good.clone();
        empty.files.clear();
        assert!(matches!(restore_to_game(&fs, &l, &a(), &empty, now(), &crate::Versions::default()), Err(Refused::BadPath(_))));
        // No root: refused.
        fs.set_root(false);
        assert_eq!(restore_to_game(&fs, &l, &a(), &good, now(), &crate::Versions::default()), Err(Refused::NoRoot));
        assert_eq!(before, snapshot(&fs));
    }

    /// A backup that looks damaged, or can't be read, stops the restore before anything
    /// is written.
    #[test]
    fn restore_to_game_writes_nothing_from_a_damaged_set() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "cur");
        put_set(&fs, &a(), "2026-12-01_12-00-00Z", "bk");
        let cut = format!("{}2026-12-01_12-00-00Z/preferences2.dat", backups(&a()));
        let whole = fs.get(&cut).unwrap();
        fs.put(&cut, &whole[..whole.len() / 2]);
        let set = set_at(&fs, &l, &a(), "2026-12-01_12-00-00Z");
        let before = snapshot(&fs);
        let rep = restore_to_game(&fs, &l, &a(), &set, now(), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 1, "{:#?}", rep.lines);
        assert!(rep.lines[0].text.contains("looks damaged") && rep.lines[0].text.contains("nothing restored"), "{:#?}", rep.lines);
        assert_eq!(before, snapshot(&fs));
    }

    /// An account with backups but no game folder is refused before anything is written.
    #[test]
    fn restore_to_game_refuses_an_account_without_a_game_folder() {
        let (fs, l) = seeded();
        let gone = AccountId::new(Place::U10, "42");
        put_set(&fs, &gone, "2026-12-01_12-00-00Z", "bk");
        let set = set_at(&fs, &l, &gone, "2026-12-01_12-00-00Z");
        let before = snapshot(&fs);
        assert_eq!(restore_to_game(&fs, &l, &gone, &set, now(), &crate::Versions::default()), Err(Refused::UnknownAccount(gone.key())));
        assert_eq!(before, snapshot(&fs), "nothing written, not even a copy");
    }

    /// No game write without its backup first.
    #[test]
    fn restore_to_game_writes_nothing_when_backups_fail() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "cur");
        put_set(&fs, &a(), "2026-12-01_12-00-00Z", "bk");
        let set = set_at(&fs, &l, &a(), "2026-12-01_12-00-00Z");
        fs.fail_writes_under(&backups(&a()));
        let before = game(&fs);
        let rep = restore_to_game(&fs, &l, &a(), &set, now(), &crate::Versions::default()).unwrap();
        assert!(rep.op_failures() > 0, "{:#?}", rep.lines);
        assert_eq!(game(&fs), before, "the game is untouched");
    }

    /// A save's restore point can mix times: a file the save backed up anew, and one whose
    /// newest backup (older) already held the game's bytes. Each file is restored from its
    /// own backup.
    #[test]
    fn restore_to_game_takes_each_file_from_its_own_backup() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "cur");
        put_set(&fs, &a(), "2026-12-01_12-00-00Z", "older");
        put_set(&fs, &a(), "2026-12-02_12-00-00Z", "newer");
        let mut set = set_at(&fs, &l, &a(), "2026-12-02_12-00-00Z");
        let older = set_at(&fs, &l, &a(), "2026-12-01_12-00-00Z");
        let prefs = set.files.iter().position(|f| f.kind == FileKind::Preferences2.into()).unwrap();
        set.files[prefs] = older.files.iter().find(|f| f.kind == FileKind::Preferences2.into()).unwrap().clone();
        let rep = restore_to_game(&fs, &l, &a(), &set, now(), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        assert_eq!(fs.get(&game_file(&l, &a(), FileKind::EntrySwaps)).unwrap(), bytes("newer", &a(), FileKind::EntrySwaps));
        assert_eq!(fs.get(&game_file(&l, &a(), FileKind::Preferences2)).unwrap(), bytes("older", &a(), FileKind::Preferences2));
    }

    /// A restore of none of the set's files is refused as that, not as a bad path.
    #[test]
    fn a_restore_of_no_file_is_refused_clearly() {
        let (fs, l) = seeded();
        put_set(&fs, &a(), "2026-12-01_12-00-00Z", "bk");
        let set = set_at(&fs, &l, &a(), "2026-12-01_12-00-00Z");
        let got = restore_kinds_to_game(&fs, &l, &a(), &set, &[], now(), &Versions::default()).unwrap_err();
        assert_eq!(got.to_string(), "No file of the backup set was chosen; nothing restored");
    }
}
