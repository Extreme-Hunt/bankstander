use crate::accounts::{discover, with_name_of};
use crate::backup::Origin;
use crate::versions::{same_version, version_of, Unusable, VersionRule, Versions};
use crate::fs::{FileInfo, Fs};
use crate::kind::{folder_kind_of, folder_state, highlights_damage, names_in, one_name, read_set, stat_sets, Kind, RelName, Shape};
use crate::layout::{is_account_id, AccountId, FileKind, Layout, Place};
use crate::synced::{record_file_for, record_file_of, same_content, sync_hash, Conflict, Found, RecordFile, Side, Unchecked, RECORD_FILES};
use chrono::{DateTime, Utc};
use std::io;
use std::path::{Path, PathBuf};
use crate::report::{shown, why, End, Refused, Report, ReportLine, Subject};

/// Whose working copies a push writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PushSource {
    /// Each target account gets its own working copies ("each to itself").
    Each,
    /// Every target account gets this account's working copies.
    From(AccountId),
}

#[derive(Debug, Clone)]
pub struct StatusRow {
    pub account: AccountId,
    pub kind: Kind,
    /// Its files in the game folder and what they are, by name (empty: it has none, a
    /// missing file); `Err` (why) when they couldn't be checked, which is not "missing".
    pub info: Result<Vec<(RelName, FileInfo)>, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveTarget {
    /// The account's game folder; a save also updates its `current/<key>/` copy.
    Game(AccountId),
    /// A folder of copies, with the game's file names. Overwritten files are backed up
    /// to `backup_dir`.
    Folder { dir: PathBuf, backup_dir: PathBuf },
}

/// Why a folder was not opened (`SaveTarget::for_folder`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotOpened {
    /// Its backups need the sync folder, and none is chosen.
    NoSyncDir,
    /// It is a backups folder or inside one (a backup set holds files under the game's
    /// names): a save would write over a backup in place, so it is never opened.
    Backup,
}

impl std::fmt::Display for NotOpened {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            NotOpened::NoSyncDir => "Choose the Backups folder first: backups of this folder go there.",
            NotOpened::Backup => "This is a backup folder. Use Backups › Restore to bring a backup back.",
        })
    }
}

/// Whether `dir` is a backups folder (`osrs_backups`, any case) or inside one, wherever
/// it is: the sync folder's, or a copy of it elsewhere. Both as written and where it
/// really is (`canonicalize`: links, `.`/`..`, a relative path, short names; else the
/// absolute path, for one that isn't there), so `.` given from inside a set folder, or a
/// link into one, is one too. The resolved path is only looked at, never kept.
fn in_backups(dir: &Path) -> bool {
    let named = |p: &Path| p.components().any(|c| c.as_os_str().to_string_lossy().eq_ignore_ascii_case("osrs_backups"));
    named(dir) || std::fs::canonicalize(dir).or_else(|_| std::path::absolute(dir)).is_ok_and(|real| named(&real))
}

/// Whether `dir` is shaped like a game account folder: `users/<decimal id>` (any case).
fn account_shaped(dir: &Path) -> bool {
    let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    crate::layout::is_account_id(&name(dir)) && dir.parent().is_some_and(|p| name(p).eq_ignore_ascii_case("users"))
}

impl SaveTarget {
    /// The account's working copies, `current/<key>/`.
    pub fn current(l: &Layout, a: &AccountId) -> SaveTarget {
        SaveTarget::Folder { dir: l.current_copies(a), backup_dir: l.backup_dir_for(a) }
    }

    /// Whether a save to it must find the game closed: the game's folder, and a PC client
    /// account folder (the client writes those on exit, over anything saved there): the
    /// known client's, and any folder shaped like one (`users/<id>`), as the client's
    /// folder may not be known yet, or be another install's.
    pub fn needs_game_closed(&self, l: &Layout) -> bool {
        match self {
            SaveTarget::Game(_) => true,
            SaveTarget::Folder { dir, .. } => l.is_pc_account_dir(dir) || account_shaped(dir),
        }
    }

    /// Whether this is `a`'s working copies.
    pub fn is_current_of(&self, l: &Layout, a: &AccountId) -> bool {
        matches!(self, SaveTarget::Folder { dir, .. } if *dir == l.current_copies(a))
    }

    /// How a folder opened on the desktop is saved, always with the game's file names,
    /// and the layout it belongs to:
    /// - a PC client account folder (`users/<id>` in the client's own folder, see
    ///   `Layout::is_pc_account_dir`) is that account: `SaveTarget::Game` (needs `sync_dir`);
    /// - `current/<key>/` backs up into `osrs_backups/<key>/` beside it;
    /// - any other folder into the sync folder `sync_dir`'s `osrs_backups/pc-<id>/`
    ///   when it is named like an account (`users/<id>`); a folder named like an account key
    ///   (`u0-<id>`) elsewhere goes into `osrs_backups/folder-<name>/`; else
    ///   `osrs_backups/<folder name>/` (`None` without a `sync_dir`).
    ///
    /// `pc_users` is the PC client's `users/` folder in use, if any (see `pc_client`).
    ///
    /// Refused ([`NotOpened::Backup`]) for a backups folder or any folder inside one: a
    /// backup set folder holds files under the game's names, and a save there would write
    /// over that backup in place.
    pub fn for_folder(dir: &Path, sync_dir: Option<&Path>, pc_users: Option<&Path>) -> Result<(SaveTarget, Layout), NotOpened> {
        SaveTarget::for_folder_with(dir, sync_dir, |s| Layout::desktop(s, pc_users.map(Path::to_path_buf)))
    }

    /// [`SaveTarget::for_folder`], with `layout` making the layout of a sync folder (the
    /// PC client's folder injected in tests).
    pub(crate) fn for_folder_with(dir: &Path, sync_dir: Option<&Path>, layout: impl Fn(PathBuf) -> Layout) -> Result<(SaveTarget, Layout), NotOpened> {
        if in_backups(dir) {
            return Err(NotOpened::Backup);
        }
        let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let account = AccountId::from_key(&name(dir));
        if let (Some(a), Some(cur)) = (&account, dir.parent().filter(|p| name(p) == "current")) {
            let l = layout(cur.parent().ok_or(NotOpened::NoSyncDir)?.to_path_buf());
            let target = SaveTarget::Folder { dir: dir.to_path_buf(), backup_dir: l.backup_dir_for(a) };
            return Ok((target, l));
        }
        let sync = sync_dir.ok_or(NotOpened::NoSyncDir)?;
        Ok(SaveTarget::folder_in(dir, layout(sync.to_path_buf())))
    }

    /// [`SaveTarget::for_folder`] of a folder outside `current/`, in layout `l`.
    pub(crate) fn folder_in(dir: &Path, l: Layout) -> (SaveTarget, Layout) {
        let name = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        // The PC client's own account folder is that account (SC-4): saved as from its
        // card, with the account's snapshot and its copy in `current/` brought in line.
        if is_account_id(&name) && l.is_pc_account_dir(dir) {
            return (SaveTarget::Game(AccountId::new(Place::Pc, &name)), l);
        }
        let backup_dir = match name {
            id if is_account_id(&id) => l.backup_dir_for(&AccountId::new(Place::Pc, &id)),
            // Named like an account but not one of ours: apart, so it is never taken for
            // that account's backups (`folder-…` is not an account key).
            n if AccountId::from_key(&n).is_some() => l.backups_root().join(format!("folder-{n}")),
            n if n.is_empty() => l.backups_root().join("folder"),
            n => l.backups_root().join(n),
        };
        (SaveTarget::Folder { dir: dir.to_path_buf(), backup_dir }, l)
    }
}

/// The line of a force close that worked.
pub const GAME_CLOSED: &str = "Game closed.";
/// The failure line when the game is still found after a force close.
pub const GAME_STILL_RUNNING: &str = "The game is still running.";

/// Force-stops the game, then checks it is gone. Nothing is retried afterwards.
pub fn force_close_game(fs: &dyn Fs) -> Report {
    let mut rep = Report::default();
    match fs.stop_game() {
        Err(e) => rep.fail(why(&e)),
        Ok(()) if matches!(fs.game_running(), Ok(false)) => rep.ok(GAME_CLOSED.to_string()),
        Ok(()) => rep.fail(GAME_STILL_RUNNING.to_string()),
    }
    rep
}

/// Refused without root (the game check couldn't run), and while the game runs. A check
/// that can't tell (an unreadable process list, a sandbox that can't see the game) is
/// refused too, saying why (`CheckFailed`), never taken as "closed".
pub(crate) fn ensure_closed(fs: &dyn Fs) -> Result<(), Refused> {
    check_closed(fs)
}

/// [`ensure_closed`] for callers outside the crate: refused without root, while the game
/// runs, and when whether it runs can't be told.
pub fn check_closed(fs: &dyn Fs) -> Result<(), Refused> {
    if !fs.root_ok() {
        return Err(Refused::NoRoot);
    }
    match fs.game_running() {
        Ok(false) => Ok(()),
        Ok(true) => Err(Refused::GameRunning),
        Err(e) => Err(Refused::CheckFailed(format!("Whether the game is running can't be told ({e}), so nothing was written to the game"))),
    }
}

/// What is backed up before a write (see `write_target`).
pub(crate) enum Before<'s, 'a> {
    /// Nothing: the app's own copy in `current/`, which is never backed up, or a file
    /// already backed up by the operation.
    Nothing,
    /// The edited copies of the account (see `CopyEdits`), as one set, before the first
    /// write to any of them.
    Edits(&'s mut CopyEdits<'a>),
    /// Every game file of the account, as one set, before the first write to any of them.
    Snapshot(&'s mut GameSnapshot),
}

/// The snapshot of one account's game files (see `backup::take_snapshot`), taken just
/// before an operation's first write to them, so nothing is backed up when nothing is
/// written. Once it failed, no game file of the account is written.
pub(crate) struct GameSnapshot {
    base: PathBuf,
    dir: PathBuf,
    key: String,
    /// What the set records as having made it.
    origin: Origin,
    /// Whether it was taken (`Some(true)`), or failed.
    taken: Option<bool>,
    /// The game files it holds, once taken: the only ones that may be removed.
    held: Vec<RelName>,
}

impl GameSnapshot {
    /// `a`'s, into `osrs_backups/<key>/`, made by `origin`; `None` without a game folder.
    pub(crate) fn of(l: &Layout, a: &AccountId, origin: Origin) -> Option<GameSnapshot> {
        Some(GameSnapshot { base: a.base(l)?, dir: l.backup_dir_for(a), key: a.key(), origin, taken: None, held: Vec::new() })
    }

    /// Takes the snapshot if not taken yet (its lines go into `rep`; `base` is the sync
    /// folder); whether the game files may now be written.
    fn ready(&mut self, fs: &dyn Fs, now: DateTime<Utc>, base: &Path, rep: &mut Report) -> bool {
        let (game, dir, key, origin, held) = (&self.base, &self.dir, &self.key, &self.origin, &mut self.held);
        *self.taken.get_or_insert_with(|| match crate::backup::take_snapshot(fs, game, dir, now, origin) {
            Ok(backs) => {
                // Each backup's name in its set (whole, in a set the snapshot made or found
                // holding the same): what a removal may take out of the game.
                held.extend(backs.iter().filter_map(|b| crate::backup::parse_backup_path(&b.path).map(|(_, n, _, _)| n)));
                backs.into_iter().for_each(|b| rep.backup(b, base));
                true
            }
            Err(e) => {
                rep.fail(format!("Could not back up the game files of {key}, so none was written: {}", why(&e)));
                false
            }
        })
    }
}

/// Backs up as `before` says (the account's edited copies, or its game snapshot), and
/// writes `data` over `dst` (owner, mode and context set by the write itself). Problems are recorded in `rep` rather than aborting. Returns
/// whether the write happened. `from` names the source and `to` names `dst`; `label` is
/// `dst` for people; `base` is the sync folder (see `Subject::text`). A game file of a
/// folder kind whose folder the game doesn't have yet (`Highlights/`) gets it made after
/// the backup (`Fs::create_game_dir`: its account folder's owner, mode and label), in an
/// account folder that is there; a missing account folder is never made ("log in with it
/// once first").
#[allow(clippy::too_many_arguments)]
fn write_target(
    fs: &dyn Fs,
    from: End,
    to: End,
    dst: &Path,
    data: &[u8],
    label: &str,
    base: &Path,
    before: Before,
    now: DateTime<Utc>,
    rep: &mut Report,
) -> bool {
    let name = from.name();
    // A folder kind's folder to make in the game, after the backup.
    let mut make: Option<(&Path, Kind)> = None;
    if let Some(dir) = dst.parent() {
        let kind = match &to {
            End::Game { name, .. } => folder_kind_of(name),
            _ => None,
        };
        // The folder that should be there and isn't, or couldn't be checked.
        let problem = match (fs.is_dir(dir), kind.zip(dir.parent())) {
            (Ok(true), _) => None,
            (Ok(false), Some((kind, account))) => match fs.is_dir(account) {
                Ok(true) => {
                    make = Some((dir, kind));
                    None
                }
                r => Some((account, r)),
            },
            (r, _) => Some((dir, r)),
        };
        match problem {
            None => {}
            Some((dir, Ok(_))) => {
                rep.fail(match &to {
                    End::Game { account, .. } => {
                        format!("{}: {name} not written: its folder {} is gone from the game; log in with it once first", account.key(), shown(dir))
                    }
                    _ => format!("{name} not written: the folder {} is gone", shown(dir)),
                });
                return false;
            }
            Some((dir, Err(e))) => {
                rep.fail(format!("{name} not written: could not check the folder {}: {}", shown(dir), why(&e)));
                return false;
            }
        }
    }
    match before {
        Before::Nothing => {}
        Before::Edits(edits) => {
            if !edits.ready(fs, now, base, rep) {
                return false;
            }
        }
        Before::Snapshot(snap) => {
            if !snap.ready(fs, now, base, rep) {
                return false;
            }
        }
    }
    if let (Some((dir, kind)), End::Game { account, .. }) = (make, &to) {
        if let Err(e) = fs.create_game_dir(dir) {
            rep.fail(format!("{}: {} could not be made: {}", account.key(), kind.shown(), why(&e)));
            return false;
        }
    }
    // The write gives a game file its owner, mode (600) and SELinux context before it is
    // renamed into place (see `rootfs::write_script_with`): no second command after it.
    if let Err(e) = fs.write(dst, data) {
        rep.fail(format!("Could not copy {name} -> {label}: {}", why(&e)));
        return false;
    }
    rep.lines.push(ReportLine::about(true, Subject::Copied { from, to }, base));
    true
}

/// A file's bytes: `None` if it is missing.
type Bytes = io::Result<Option<Vec<u8>>>;

/// The bytes of `p`; `None` if it is missing, also when it goes between the check and
/// the read.
fn read_if_there(fs: &dyn Fs, p: &Path) -> Bytes {
    if fs.info(p)?.is_none() {
        return Ok(None);
    }
    match fs.read(p) {
        Ok(d) => Ok(Some(d)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Why `data`, a `kind` file, looks damaged, if it does: empty, or a preferences2.dat cut
/// short or not in the known format (malformed, or more bytes after its end). A version
/// or record type the parser doesn't know is not damage: such files still move (a game
/// update may write them). An entry swap file is also damaged when its first line isn't
/// a version number (by the parser's rule: a CRLF `1\r` is, a BOM before it or a space
/// after it is not; another number is a version the parser may not know) or its bytes
/// don't end in a newline (cut short; a CRLF file ends in one too); the parser itself
/// stays lenient about the end. The missing final newline is a sign of a write in
/// progress only while the game may be writing: see [`looks_damaged_at_rest`].
pub fn looks_damaged(kind: FileKind, data: &[u8]) -> Option<String> {
    damage(kind, data, false)
}

/// [`looks_damaged`] without the "cut short" test of a swap file's final newline, for a
/// file nothing may be writing: a copy, a backup, or a game file read with the game
/// closed. A file saved by hand (Notepad) may well end without one.
pub fn looks_damaged_at_rest(kind: FileKind, data: &[u8]) -> Option<String> {
    damage(kind, data, true)
}

/// Why `data`, the file `name` of `kind`, looks damaged: a game file's check (see
/// [`looks_damaged`]; `at_rest`: see [`looks_damaged_at_rest`]), or a Highlights file's
/// by its name (see [`highlights_damage`]: one whose format the app knows, empty or not
/// JSON; the same whether or not the game may be writing it).
pub(crate) fn kind_damage(kind: Kind, name: &RelName, data: &[u8], at_rest: bool) -> Option<String> {
    match kind {
        Kind::File(k) => damage(k, data, at_rest),
        Kind::Highlights => highlights_damage(name, data),
    }
}

/// Why `data` looks damaged (see [`looks_damaged`]); `at_rest`: a missing final newline
/// is no damage.
fn damage(kind: FileKind, data: &[u8], at_rest: bool) -> Option<String> {
    use osrs_formats::FormatError;
    if data.is_empty() {
        return Some("it is empty".into());
    }
    match kind {
        FileKind::Preferences2 => match osrs_formats::Prefs::parse(data) {
            Err(e @ FormatError::Truncated { .. }) => Some(format!("it is cut short: {e}")),
            Err(e @ FormatError::Malformed { .. }) => Some(format!("it is not in the known format: {e}")),
            _ => None,
        },
        FileKind::EntrySwaps | FileKind::EntrySwapsAlt => {
            // As `SwapFile::parse` reads it: up to the first `\n`, without trailing `\r`s.
            let mut first = data.split(|b| *b == b'\n').next().unwrap_or_default();
            while let Some(rest) = first.strip_suffix(b"\r") {
                first = rest;
            }
            if first.is_empty() || !first.iter().all(u8::is_ascii_digit) {
                Some("its first line is not a version number".into())
            } else if !at_rest && !data.ends_with(b"\n") {
                Some("it is cut short: it does not end in a newline".into())
            } else {
                None
            }
        }
    }
}

/// Writes `data` over `dst` (see `write_target`), unless `dst` already holds exactly
/// that: then nothing is written or backed up, and it says "Unchanged". `created`: `dst`
/// was missing, and the line says it was created. `from` names the source, `to` names
/// `dst`. Returns whether `dst` now holds `data` (written, or unchanged).
#[allow(clippy::too_many_arguments)]
fn put(fs: &dyn Fs, (from, to): (End, End), dst: &Path, data: &[u8], label: &str, base: &Path, before: Before, now: DateTime<Utc>, rep: &mut Report, created: bool) -> bool {
    let name = to.name();
    let rel = match (&from, &to) {
        (End::Game { name, .. }, _) | (_, End::Game { name, .. }) => Some(name),
        _ => None,
    };
    if !created && rel.map_or_else(|| unchanged_bytes(fs, dst, data), |rel| unchanged(fs, dst, rel, data)) {
        rep.ok(format!("Unchanged: {name} in {label}"));
        return true;
    }
    if !write_target(fs, from, to, dst, data, label, base, before, now, rep) {
        return false;
    }
    if created {
        let line = rep.lines.last_mut().expect("a written copy reports a line");
        if let Some(Subject::Copied { from, to }) = line.subject.take() {
            *line = ReportLine::about(true, Subject::Created { from, to }, base);
        }
    }
    true
}

/// Removes the files `names` of a folder kind (`Highlights/…`, never a game file of its
/// own) from `base`, a game folder or a copy folder, once `before` is ready (the game's
/// snapshot, or the set of the edited copies): nothing is removed when it can't be. Each
/// goes as one plain file ([`Fs::remove_game_files`]: links and folders refused), all
/// in one batch. A game file goes only when the snapshot holds it (its bytes in a whole
/// set, renamed into place before this). Each removed file is a line (`at` names it) and
/// joins `gone`; each that isn't is a failed line, whatever its error: a removal that
/// failed is never "already gone". Whether every one went.
#[allow(clippy::too_many_arguments)]
fn remove_kind_files(fs: &dyn Fs, base: &Path, names: &[RelName], at: &dyn Fn(&RelName) -> End, before: Before, now: DateTime<Utc>, sync: &Path, rep: &mut Report, gone: &mut Vec<RelName>) -> bool {
    if names.is_empty() {
        return true;
    }
    let mut ok = true;
    let mut ask: Vec<&RelName> = Vec::new();
    for n in names {
        if folder_kind_of(n).is_some() {
            ask.push(n);
        } else {
            rep.fail(format!("{n} not removed: only a folder kind's files are"));
            ok = false;
        }
    }
    let ready = match before {
        Before::Nothing => true,
        Before::Edits(edits) => edits.ready(fs, now, sync, rep),
        Before::Snapshot(snap) => {
            let ready = snap.ready(fs, now, sync, rep);
            let held = &snap.held;
            ask.retain(|n| {
                let backed = held.contains(n);
                if !backed && ready {
                    rep.fail(format!("{}: {n} not removed: the backup just made doesn't hold it", snap.key));
                }
                backed
            });
            ok &= ask.len() == names.len();
            ready
        }
    };
    if !ready {
        return false;
    }
    let paths: Vec<PathBuf> = ask.iter().map(|n| n.path_in(base)).collect();
    let done = fs.remove_game_files(&paths);
    for (i, n) in ask.iter().enumerate() {
        match done.get(i) {
            Some(Ok(())) => {
                rep.lines.push(ReportLine::about(true, Subject::FileRemoved(at(n)), sync));
                gone.push((*n).clone());
            }
            Some(Err(e)) => {
                rep.fail(format!("Could not remove {}: {}", shown(&paths[i]), why(e)));
                ok = false;
            }
            None => {
                rep.fail(format!("Could not remove {}: no answer", shown(&paths[i])));
                ok = false;
            }
        }
    }
    ok
}

/// One file synced by a pull, push or save to the game: its name, the hash of the game
/// file now, and of the copy now (`None`: keep what the record says, a push from another
/// account's copy).
type SyncedNow = (RelName, u64, Option<u64>);

/// Brings `a`'s sync records in line with the files `done` synced: each record file
/// (`synced.txt`, the Highlights record) gets the lines of its own files, in one write of
/// its own, so one that fails never keeps the other from being written. A file of `gone`,
/// whose copy this run removed (a mirror), loses its line; every other line is kept as it
/// was, so a copy file the run neither wrote nor removed (a Copy from an account lacking
/// it) keeps its copy hash and is still told when edited. A record file this run has
/// nothing for is left alone, and none is made empty. An account without a copy folder
/// gets none (no folder is made for it). A record that can't be written is a failed
/// line, but not a failure of the run (see `Report::fail_record`).
fn record_synced(fs: &dyn Fs, l: &Layout, a: &AccountId, done: &[SyncedNow], gone: &[RelName], rep: &mut Report) {
    record_synced_with(fs, l, a, done, gone, &[], rep);
}

/// [`record_synced`], and each file of `game_gone`, whose game file this run removed but
/// not its copy (a Copy from another account, a restore whose copy removal failed), keeps
/// its line with its game said gone and its copy hash as it was: a later check never takes
/// its absence for a change in the game, and an edited copy is still told.
fn record_synced_with(fs: &dyn Fs, l: &Layout, a: &AccountId, done: &[SyncedNow], gone: &[RelName], game_gone: &[RelName], rep: &mut Report) {
    if done.is_empty() && gone.is_empty() && game_gone.is_empty() {
        return;
    }
    debug_assert!(done.iter().map(|(n, _, _)| n).chain(gone).chain(game_gone).all(|n| record_file_for(n).is_some()), "a synced file no record holds");
    debug_assert!(game_gone.iter().all(|n| record_file_for(n).is_some_and(|rf| rf.game_gone)), "a game file gone that its record can't say");
    match fs.is_dir(&l.current_copies(a)) {
        Ok(true) => {}
        Ok(false) => return,
        Err(e) => return rep.fail_record(format!("Could not record the sync state of {}: {}", a.key(), why(&e))),
    }
    let of = |rf: &RecordFile, names: &'_ [RelName]| -> Vec<RelName> { names.iter().filter(|n| record_file_for(n).is_some_and(|f| f.name == rf.name)).cloned().collect() };
    // Each record file this run changes: its lines, those dropped, those whose game is gone.
    let parts: Vec<_> = RECORD_FILES
        .into_iter()
        .map(|rf| {
            let part: Vec<&SyncedNow> = done.iter().filter(|(n, _, _)| record_file_for(n).is_some_and(|f| f.name == rf.name)).collect();
            (rf, part, of(rf, gone), of(rf, game_gone))
        })
        .filter(|(_, part, removed, game_gone)| !part.is_empty() || !removed.is_empty() || !game_gone.is_empty())
        .collect();
    // The records it changes, read in one batch.
    let rfs: Vec<&RecordFile> = parts.iter().map(|(rf, ..)| *rf).collect();
    for ((rf, part, removed, game_gone), read) in parts.iter().zip(crate::synced::read_strict_many(fs, &rfs, l, a)) {
        record_part(fs, l, a, rf, read, part, removed, game_gone, rep);
    }
}

/// [`record_synced_with`] of one record file `rf`, as `read` (see `synced::read_strict`):
/// its lines `part`, the lines of `gone` dropped (a file in both keeps this run's line),
/// those of `game_gone` with their game said gone. Written only when it gets this run's
/// lines, loses or changes some, or was damaged (then started afresh).
#[allow(clippy::too_many_arguments)]
fn record_part(fs: &dyn Fs, l: &Layout, a: &AccountId, rf: &RecordFile, read: io::Result<crate::synced::Record>, part: &[&SyncedNow], gone: &[RelName], game_gone: &[RelName], rep: &mut Report) {
    let failed = |rep: &mut Report, e: &io::Error| rep.fail_record(format!("Could not record the {}sync state of {}: {}", rf.about, a.key(), why(e)));
    // A record that can't be read is not written over with this run's lines alone: the
    // other files' lines would be lost. A damaged one (read, but not understood) is moved
    // aside once as `<name>.damaged` (a copy, written before the record is replaced; an
    // older one there is replaced) and a fresh record started, so the account isn't left
    // without one for good (SC-3); one line says so.
    let mut fresh = false;
    let mut record = match read {
        Ok(r) => r,
        Err(e) if e.kind() == io::ErrorKind::InvalidData => {
            let path = crate::synced::record_path(rf, l, a);
            let aside = crate::synced::damaged_path(rf, l, a);
            if fs.read(&path).and_then(|b| fs.write(&aside, &b)).is_err() {
                return rep.fail_record(format!("Could not record the {}sync state of {}: {} can't be read and could not be moved aside; kept as is", rf.about, a.key(), shown(&path)));
            }
            let name = aside.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            rep.fail_record(format!("{}: {} was damaged: moved aside as {name}; a new record is started", a.key(), shown(&path)));
            fresh = true;
            crate::synced::Record::new()
        }
        Err(e) => return failed(rep, &e),
    };
    // Each line as it was: a copy hash not known (`None`) is kept from it.
    let was = record.clone();
    record.retain(|n, _| !gone.contains(n));
    for n in game_gone {
        if let Some(line) = record.get_mut(n) {
            line.game = None;
        }
    }
    for (name, game, copy) in part {
        let copy = copy.or_else(|| was.get(name).and_then(|s| s.copy));
        record.insert(name.clone(), crate::synced::Synced { game: Some(*game), copy });
    }
    if part.is_empty() && record == was && !fresh {
        return;
    }
    if let Err(e) = crate::synced::write(fs, rf, l, a, &record) {
        failed(rep, &e);
    }
}

/// What comes before overwriting a file of `a`'s copy in `current/<key>/`. The copy is the
/// app's own and not backed up, unless it holds what its sync record says it was not
/// (edits saved into `current/<key>/` with Open folder…, which exist nowhere else): such
/// files are backed up first into `osrs_backups/<key>/`, every one of the kinds the
/// operation may write in one set (see `backup::back_up`), made before the first of them
/// is overwritten. A folder kind goes into it whole (every file of its copy folder, since
/// a set holds such a kind completely or not at all) as soon as any of its files is
/// edited, and then every file of it waits for the set. A copy without a record line is
/// taken as the app's own. Every doubt leans toward a backup: a record that can't be read
/// or is damaged counts every copy file it would have a line for as edited (the other
/// record still counts), and so does a copy file that can't be read (the set then fails,
/// so no edited copy is overwritten).
pub(crate) struct CopyEdits<'a> {
    /// The record of each record file the copies have lines in (see
    /// `synced::record_file_for`); `None` when it couldn't be read or is damaged.
    records: Vec<(&'static str, Option<crate::synced::Record>)>,
    dir: &'a Path,
    /// `a`'s copy folder, `current/<key>/`.
    copy_dir: PathBuf,
    /// What the set records as having made it.
    origin: Origin,
    /// The copies of the kinds the operation may write: each file's name and path.
    copies: Vec<(RelName, PathBuf)>,
    /// Each folder kind of the copies, and whether any file of its copy folder is edited
    /// (or that couldn't be told), once asked.
    kinds: Vec<(Kind, Option<bool>)>,
    /// The folder kinds backed up whole though none of their files is edited (see
    /// [`CopyEdits::whole`]).
    whole: Vec<Kind>,
    /// Whether the set was taken (`Some(true)`), or failed.
    taken: Option<bool>,
}

impl<'a> CopyEdits<'a> {
    /// `dir` is `a`'s backup folder (`Layout::backup_dir_for`); `names` the files the
    /// operation may write, `kinds` the kinds it writes (a folder kind's copy files may be
    /// written or removed though none of them is named); `origin` the operation. The
    /// records of those files and kinds are read, and no other.
    pub(crate) fn of(fs: &dyn Fs, l: &Layout, a: &AccountId, dir: &'a Path, names: &[RelName], kinds: &[Kind], origin: Origin) -> Self {
        let copies = names.iter().map(|n| (n.clone(), l.current_rel(a, n))).collect();
        let wanted: Vec<&RecordFile> = RECORD_FILES
            .into_iter()
            .filter(|rf| names.iter().any(|n| (rf.accepts)(n)) || kinds.iter().any(|k| record_file_of(*k).name == rf.name))
            .collect();
        // Read in one batch.
        let records = wanted.iter().map(|rf| rf.name).zip(crate::synced::read_strict_many(fs, &wanted, l, a).into_iter().map(Result::ok)).collect();
        let folders = kinds.iter().copied().filter(|k| k.single().is_none());
        let mut kinds: Vec<(Kind, Option<bool>)> = Vec::new();
        for k in names.iter().filter_map(folder_kind_of).chain(folders) {
            if !kinds.iter().any(|(had, _)| *had == k) {
                kinds.push((k, None));
            }
        }
        CopyEdits { records, dir, copy_dir: l.current_copies(a), origin, copies, kinds, whole: Vec::new(), taken: None }
    }

    /// Has folder kind `kind`'s copy go into the set whole, edited or not, and every file
    /// of it wait for the set: a run about to remove all of its files (a pull from a game
    /// with none of them) keeps them somewhere first. Whether the set will hold it: never
    /// once the set was taken without it (the run then removes none of its files).
    pub(crate) fn whole(&mut self, kind: Kind) -> bool {
        if self.whole.contains(&kind) {
            return true;
        }
        if self.taken.is_some() {
            return false;
        }
        self.whole.push(kind);
        match self.kinds.iter().position(|(k, _)| *k == kind) {
            Some(i) => self.kinds[i].1 = Some(true),
            None => self.kinds.push((kind, Some(true))),
        }
        true
    }

    /// Whether `data`, the copy named `name`, is edited (see [`CopyEdits`]).
    fn edited_bytes(&self, name: &RelName, data: &[u8]) -> bool {
        match self.synced_copy(name) {
            None => false,
            Some(h) => h.is_none_or(|h| sync_hash(name, data) != h),
        }
    }

    /// The copy hash `name`'s record line holds: `None` when it is the app's own (no line
    /// with a copy hash, or no record file holds such a name), `Some(None)` when its
    /// record couldn't be read, or was never read (an unknown state is backed up).
    fn synced_copy(&self, name: &RelName) -> Option<Option<u64>> {
        let rf = record_file_for(name)?;
        match self.records.iter().find(|(n, _)| *n == rf.name).map(|(_, r)| r) {
            Some(Some(r)) => r.get(name).and_then(|r| r.copy).map(Some),
            Some(None) | None => Some(None),
        }
    }

    /// The bytes of `copy`, the copy named `name`, if it is edited (see [`CopyEdits`]):
    /// `None` when it isn't, an error when it is but can't be read.
    fn edited(&self, fs: &dyn Fs, name: &RelName, copy: &Path) -> io::Result<Option<Vec<u8>>> {
        if self.synced_copy(name).is_none() {
            return Ok(None);
        }
        match fs.read(copy) {
            Ok(d) => Ok(self.edited_bytes(name, &d).then_some(d)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// The files of folder kind `kind` in the copy folder, if any of them is edited:
    /// `Ok(None)` when none is. A record read whole with no copy hash of the kind's files
    /// has every copy file of it as the app's own: none is read.
    fn edited_kind(&self, fs: &dyn Fs, kind: Kind) -> io::Result<Option<crate::kind::FileSet>> {
        let rf = record_file_of(kind);
        let shape = kind.shape();
        if let Some((_, Some(r))) = self.records.iter().find(|(n, _)| *n == rf.name) {
            if !r.iter().any(|(n, s)| shape.owns(n) && s.copy.is_some()) {
                return Ok(None);
            }
        }
        let set = read_set(fs, &shape, &self.copy_dir)?;
        Ok(set.iter().any(|(n, d)| self.edited_bytes(n, d)).then_some(set))
    }

    /// Whether folder kind `kind`'s copy has an edited file (or that couldn't be told).
    fn kind_edited(&mut self, fs: &dyn Fs, kind: Kind) -> bool {
        let at = self.kinds.iter().position(|(k, _)| *k == kind);
        if let Some(Some(known)) = at.map(|i| self.kinds[i].1) {
            return known;
        }
        let edited = !matches!(self.edited_kind(fs, kind), Ok(None));
        match at {
            Some(i) => self.kinds[i].1 = Some(edited),
            None => self.kinds.push((kind, Some(edited))),
        }
        edited
    }

    /// The `Before` for overwriting `copy`, the copy named `name`: the set of edited
    /// copies when it is one of them (or can't be read), or of a folder kind with one,
    /// else nothing.
    pub(crate) fn before<'s>(&'s mut self, fs: &dyn Fs, name: &RelName, copy: &Path) -> Option<Before<'s, 'a>> {
        let edited = match folder_kind_of(name) {
            Some(kind) => self.kind_edited(fs, kind),
            None => !matches!(self.edited(fs, name, copy), Ok(None)),
        };
        Some(if edited { Before::Edits(self) } else { Before::Nothing })
    }

    /// The files the set of edited copies holds: each edited copy of a one-file kind, and
    /// every file of a folder kind with an edited one; `None` (each failure in `rep`) when
    /// any can't be read, so no set is made.
    fn to_back_up(&self, fs: &dyn Fs, rep: &mut Report) -> Option<Vec<(RelName, Vec<u8>)>> {
        let mut files: Vec<(RelName, Vec<u8>)> = Vec::new();
        let mut ok = true;
        for (name, copy) in self.copies.iter().filter(|(n, _)| folder_kind_of(n).is_none()) {
            match self.edited(fs, name, copy) {
                Ok(Some(d)) => files.push((name.clone(), d)),
                Ok(None) => {}
                Err(e) => {
                    rep.fail(format!("Could not back up {}, so no edited copy was overwritten: {}", shown(copy), why(&e)));
                    ok = false;
                }
            }
        }
        // Each folder kind's copy folder is read again here, as the set is taken: what is
        // backed up is what is there now, before anything of the kind is written (its
        // files waited for this set). A kind already found unedited may have files
        // written since: it stays out.
        for (kind, _) in self.kinds.iter().filter(|(_, known)| *known != Some(false)) {
            let read = if self.whole.contains(kind) { read_set(fs, &kind.shape(), &self.copy_dir).map(Some) } else { self.edited_kind(fs, *kind) };
            match read {
                Ok(Some(set)) => files.extend(set),
                Ok(None) => {}
                Err(e) => {
                    let Shape::Folder { dir, .. } = kind.shape() else { continue };
                    rep.fail(format!("Could not back up {}, so no edited copy was overwritten: {}", shown(&self.copy_dir.join(dir)), why(&e)));
                    ok = false;
                }
            }
        }
        ok.then_some(files)
    }

    /// Takes the set of edited copies if not taken yet (its lines go into `rep`; `base`
    /// is the sync folder); whether an edited copy may now be written.
    fn ready(&mut self, fs: &dyn Fs, now: DateTime<Utc>, base: &Path, rep: &mut Report) -> bool {
        if let Some(t) = self.taken {
            return t;
        }
        let mut ok = false;
        if let Some(files) = self.to_back_up(fs, rep) {
            let set: Vec<(RelName, &[u8])> = files.iter().map(|(n, d)| (n.clone(), d.as_slice())).collect();
            match crate::backup::back_up(fs, self.dir, &set, now, &self.origin) {
                Ok(backs) => {
                    backs.into_iter().for_each(|b| rep.backup(b, base));
                    ok = true;
                }
                Err(e) => rep.fail(format!("Could not back up the edited copies into {}, so none was overwritten: {}", shown(self.dir), why(&e))),
            }
        }
        self.taken = Some(ok);
        ok
    }
}

/// The names of `shape`'s files an operation carries from folder `dir`: a one-file
/// shape's name, there or not (a missing file is told where it is read, as a skip); a
/// folder's files there (see `kind::names_in`). `Err`: the folder (its path) couldn't be
/// listed, which is not "none".
/// What [`names_of`] gives: the names, or the folder that couldn't be read and why.
type GameNames = Result<Vec<RelName>, (PathBuf, io::Error)>;

fn names_of(fs: &dyn Fs, shape: &Shape, dir: &Path) -> GameNames {
    match shape {
        Shape::One(name) => one_name(name).map(|r| vec![r]).map_err(|e| (dir.to_path_buf(), e)),
        Shape::Folder { dir: sub, .. } => names_in(fs, shape, dir).map_err(|e| (dir.join(sub), e)),
    }
}

/// How report texts name `a`'s working-copy folder: `current/<key>/`.
pub(crate) fn current_label(a: &AccountId) -> String {
    format!("current/{}/", a.key())
}

/// Whether the game file `name` (at `file`) exists. A missing one is reported as a
/// neutral skip: accounts need not have all three files.
fn game_has(fs: &dyn Fs, a: &AccountId, name: &RelName, file: &Path, rep: &mut Report) -> bool {
    if matches!(fs.info(file), Ok(None)) {
        skipped(rep, a, name);
        return false;
    }
    true
}

fn skipped(rep: &mut Report, a: &AccountId, name: &RelName) {
    let subject = Subject::Skipped { account: a.clone(), name: name.to_string() };
    // A skip names no path: no sync folder needed.
    rep.lines.push(ReportLine::about(true, subject, Path::new("")));
}


/// Makes the folder holding `a`'s working copies; false (and reported) if it can't be made.
pub(crate) fn ensure_current(fs: &dyn Fs, l: &Layout, a: &AccountId, rep: &mut Report) -> bool {
    let cur = l.current_copies(a);
    if let Err(e) = fs.create_dir_all(&cur) {
        rep.fail(format!("Could not create {}: {}", shown(&cur), why(&e)));
        return false;
    }
    true
}

/// Whether `dst`, the file `rel`, holds `data` already: the same content (see
/// [`same_content`]: highlights the game wrote in another order are), so it is left alone.
pub(crate) fn unchanged(fs: &dyn Fs, dst: &Path, rel: &RelName, data: &[u8]) -> bool {
    matches!(fs.read(dst), Ok(d) if same_content(rel, &d, data))
}

/// Whether `dst` holds exactly `data`.
fn unchanged_bytes(fs: &dyn Fs, dst: &Path, data: &[u8]) -> bool {
    matches!(fs.read(dst), Ok(d) if d == data)
}

/// Each kind of every discovered account, except removed ones. An unreadable
/// the settings file (`removed`) is an error, not "none removed". The editor does this itself
/// (it lists removed accounts apart); tests use it.
#[cfg(test)]
pub fn status(fs: &dyn Fs, l: &Layout) -> io::Result<Vec<StatusRow>> {
    let removed = crate::removed::try_read(fs, l)?;
    let kept: Vec<AccountId> = discover(fs, l).accounts.into_iter().filter(|a| !removed.contains(a)).collect();
    Ok(status_for(fs, l, &kept))
}

/// Each kind of each of `accts` (already discovered), in `Kind::ALL` order, with its files.
/// All of them checked in one batch ([`Fs::stat_many`], see `kind::stat_sets`).
pub fn status_for(fs: &dyn Fs, l: &Layout, accts: &[AccountId]) -> Vec<StatusRow> {
    let rows: Vec<(AccountId, Kind, PathBuf)> = accts
        .iter()
        .filter_map(|a| Some((a, a.base(l)?)))
        .flat_map(|(a, base)| Kind::ALL.iter().map(move |&k| (a.clone(), k, base.clone())))
        .collect();
    let sets: Vec<(Shape, PathBuf)> = rows.iter().map(|(_, k, base)| (k.shape(), base.clone())).collect();
    rows.into_iter()
        .zip(stat_sets(fs, &sets))
        .map(|((account, kind, _), info)| StatusRow { account, kind, info: info.map_err(|e| why(&e)) })
        .collect()
}

/// Lists the folders of the folder kinds among `kinds` under each of `bases` in one batch
/// (`Fs::list_entries_many`: on the phone one root command), for what a job asks of them
/// after: under a job's `CachedFs` each listing is then answered from memory (a folder
/// surely missing too; one whose listing failed is asked again, and fails as it did).
fn list_folders_once(fs: &dyn Fs, kinds: &[Kind], bases: &[PathBuf]) {
    let dirs: Vec<PathBuf> = kinds
        .iter()
        .filter_map(|k| match k.shape() {
            Shape::Folder { dir, .. } => Some(dir),
            Shape::One(_) => None,
        })
        .flat_map(|dir| bases.iter().map(move |b| b.join(dir)))
        .collect();
    if !dirs.is_empty() {
        let _ = fs.list_entries_many(&dirs);
    }
}

/// Copies `a`'s game files to its working copy (`Layout::current_path`), over the old
/// copy, backing up a copy file edited since its sync first (see `CopyEdits`). A file the account doesn't have is skipped, and so is one that looks
/// damaged (see `looks_damaged`): the game may run and be writing it, and only then does the
/// line say to close it; with the game closed, only what [`looks_damaged_at_rest`] calls
/// damage is. `running` caches the game check, asked only once a game file looks damaged
/// (a failed check counts as running). A folder kind's copy mirrors the game's folder
/// exactly, all or nothing (see `pull_folder`). The sync record is brought in line
/// with the files it now has as pulled (see `record_synced`).
fn pull_one(fs: &dyn Fs, l: &Layout, a: &AccountId, kinds: &[Kind], now: DateTime<Utc>, running: &mut Option<bool>, rep: &mut Report) {
    let Some(base) = a.base(l) else { return };
    if !ensure_current(fs, l, a, rep) {
        return;
    }
    let label = current_label(a);
    let mut done: Vec<SyncedNow> = Vec::new();
    let backup_dir = l.backup_dir_for(a);
    list_folders_once(fs, kinds, &[base.clone(), l.current_copies(a)]);
    // Each one-file kind's file in the game folder, there or not.
    let mut files: Vec<(Kind, RelName)> = Vec::new();
    for &kind in Kind::ALL.iter().filter(|k| k.single().is_some()) {
        match names_of(fs, &kind.shape(), &base) {
            Ok(names) => files.extend(names.into_iter().map(|n| (kind, n))),
            Err((dir, e)) => rep.fail(format!("Could not read {}: {}", shown(&dir), why(&e))),
        }
    }
    let names: Vec<RelName> = files.iter().map(|(_, n)| n.clone()).collect();
    // A pull is the first step of a Copy from `a` (its copy refreshed before it is copied).
    let mut edits = CopyEdits::of(fs, l, a, &backup_dir, &names, kinds, Origin::CopyFrom(a.clone()));
    // A folder kind the game has none of while the copy has some: the pull will empty the
    // copy's, so it goes into the set whole, decided before a one-file kind's edited copy
    // can have the set taken (both folders are listed already, see `list_folders_once`).
    // Each folder kind's game listing is taken here, once, and handed to `pull_folder`.
    let cur = l.current_copies(a);
    let mut listed: Vec<(Kind, GameNames)> = Vec::new();
    for &kind in kinds.iter().filter(|k| k.single().is_none()) {
        let shape = kind.shape();
        let game = names_of(fs, &shape, &base);
        if let (Ok(game), Ok(Some(copies))) = (&game, folder_state(fs, &shape, &cur)) {
            if game.is_empty() && !copies.is_empty() {
                edits.whole(kind);
            }
        }
        listed.push((kind, game));
    }
    for (kind, name) in files {
        let (src, dst) = (name.path_in(&base), l.current_rel(a, &name));
        if !game_has(fs, a, &name, &src, rep) {
            continue;
        }
        let data = match read_if_there(fs, &src) {
            Ok(Some(d)) => d,
            Ok(None) => {
                rep.fail(format!("{}: {name} not copied: the game file {} went away while it was read", a.key(), shown(&src)));
                continue;
            }
            Err(e) => {
                rep.fail(format!("Could not read {}: {}", shown(&src), why(&e)));
                continue;
            }
        };
        // The game may run during a pull, and be writing this file right now. With the
        // game closed, a swap file's missing final newline is no damage (see
        // `looks_damaged_at_rest`).
        if let Some(how) = kind_damage(kind, &name, &data, false) {
            if *running.get_or_insert_with(|| fs.game_running().unwrap_or(true)) {
                rep.fail(format!("{}: {name} not copied: the game file looked mid-write ({how}). Try again after closing the game.", a.key()));
                continue;
            }
            if let Some(how) = kind_damage(kind, &name, &data, true) {
                rep.fail(format!("{}: {name} not copied: the game file is damaged ({how}). Your copy is kept as it was.", a.key()));
                continue;
            }
        }
        let ends = (End::Game { account: a.clone(), name: name.clone() }, End::Copy { account: a.clone(), path: dst.clone() });
        let Some(before) = edits.before(fs, &name, &dst) else { continue };
        if put(fs, ends, &dst, &data, &label, &l.sync_dir, before, now, rep, false) {
            let h = sync_hash(&name, &data);
            done.push((name, h, Some(h)));
        }
    }
    let mut gone: Vec<RelName> = Vec::new();
    for (kind, game) in listed {
        pull_folder(fs, l, a, kind, game, &base, &mut edits, running, now, rep, &mut done, &mut gone);
    }
    record_synced(fs, l, a, &done, &gone, rep);
}

/// A pull of folder kind `kind` (see `pull_one`), whose game folder `game` lists: `a`'s copy folder of it
/// (`current/<key>/Highlights/`, made when missing, also when the game has none) mirrors
/// the game's folder (`base`'s) exactly: each game file written over its copy (an
/// unchanged one left alone), then each copy file the game lacks removed, the copies
/// edited since their sync backed up first, the whole kind as one set (see
/// `CopyEdits`). All or nothing: a game folder or file that can't be listed or read, or
/// a file that looks damaged (mid-write while the game may run), leaves the copy folder
/// as it was, one failed line saying why; a copy folder that can't be listed or made
/// too. A copy written in part (a write failed) has nothing removed. The files synced
/// join `done`, the copies removed `gone`.
#[allow(clippy::too_many_arguments)]
fn pull_folder(
    fs: &dyn Fs,
    l: &Layout,
    a: &AccountId,
    kind: Kind,
    game: GameNames,
    base: &Path,
    edits: &mut CopyEdits,
    running: &mut Option<bool>,
    now: DateTime<Utc>,
    rep: &mut Report,
    done: &mut Vec<SyncedNow>,
    gone: &mut Vec<RelName>,
) {
    let shape = kind.shape();
    let Shape::Folder { dir: sub, .. } = shape else { return };
    let (key, shown_kind) = (a.key(), kind.shown());
    let cur = l.current_copies(a);
    let kept = "Your copies are kept as they were.";
    let names = match game {
        Ok(n) => n,
        Err((dir, e)) => return rep.fail(format!("{key}: {shown_kind} not copied: could not read {}: {}. {kept}", shown(&dir), why(&e))),
    };
    let paths: Vec<PathBuf> = names.iter().map(|n| n.path_in(base)).collect();
    let read = if paths.is_empty() { Vec::new() } else { fs.read_many(&paths) };
    let mut files: Vec<(RelName, Vec<u8>)> = Vec::new();
    for (i, name) in names.iter().enumerate() {
        let data = match read.get(i) {
            Some(Ok(d)) => d.clone(),
            Some(Err(e)) if e.kind() == io::ErrorKind::NotFound => {
                return rep.fail(format!("{key}: {shown_kind} not copied: the game file {} went away while it was read. {kept}", shown(&paths[i])))
            }
            Some(Err(e)) => return rep.fail(format!("{key}: {shown_kind} not copied: could not read {}: {}. {kept}", shown(&paths[i]), why(e))),
            None => return rep.fail(format!("{key}: {shown_kind} not copied: {} was not read. {kept}", shown(&paths[i]))),
        };
        if let Some(how) = kind_damage(kind, name, &data, false) {
            return rep.fail(if *running.get_or_insert_with(|| fs.game_running().unwrap_or(true)) {
                format!("{key}: {shown_kind} not copied: the game file {name} looked mid-write ({how}). Try again after closing the game.")
            } else {
                format!("{key}: {shown_kind} not copied: the game file {name} is damaged ({how}). {kept}")
            });
        }
        files.push((name.clone(), data));
    }
    let folder = cur.join(sub);
    let copies = match folder_state(fs, &shape, &cur) {
        Ok(Some(c)) => c,
        Ok(None) => match fs.create_dir_all(&folder) {
            Ok(()) => Vec::new(),
            Err(e) => return rep.fail(format!("{key}: {shown_kind} not copied: could not create {}: {}", shown(&folder), why(&e))),
        },
        Err(e) => return rep.fail(format!("{key}: {shown_kind} not copied: could not read {}: {}. {kept}", shown(&folder), why(&e))),
    };
    let label = current_label(a);
    let mut whole = true;
    for (name, data) in &files {
        let dst = l.current_rel(a, name);
        let ends = (End::Game { account: a.clone(), name: name.clone() }, End::Copy { account: a.clone(), path: dst.clone() });
        let Some(before) = edits.before(fs, name, &dst) else { continue };
        if put(fs, ends, &dst, data, &label, &l.sync_dir, before, now, rep, false) {
            let h = sync_hash(name, data);
            done.push((name.clone(), h, Some(h)));
        } else {
            whole = false;
        }
    }
    let extra: Vec<RelName> = copies.into_iter().filter(|c| !files.iter().any(|(n, _)| n == c)).collect();
    if !whole || extra.is_empty() {
        return;
    }
    // The game has none of the kind left: the pull empties the copy's, which may be the
    // only place its files still are; they are backed up first, edited or not (decided in
    // `pull_one`, before the set could be taken: a set taken without them removes none).
    if files.is_empty() && !edits.whole(kind) {
        return rep.fail(format!("{key}: {shown_kind} not copied: the backup just made doesn't hold {}, so none of it was removed. {kept}", shown(&folder)));
    }
    let first = l.current_rel(a, &extra[0]);
    let Some(before) = edits.before(fs, &extra[0], &first) else { return };
    let at = |n: &RelName| End::Copy { account: a.clone(), path: l.current_rel(a, n) };
    remove_kind_files(fs, &cur, &extra, &at, before, now, &l.sync_dir, rep, gone);
}

/// Pulls one account's game files to its working copy (see `pull_one`).
/// Refused without root (`NoRoot`), and when the account is removed or not discovered
/// (`UnknownAccount`); an unreadable removed list, or accounts that couldn't be listed
/// where it would be, is a failed line. Backup retention runs afterwards.
pub fn pull_account(fs: &dyn Fs, l: &Layout, a: &AccountId, now: DateTime<Utc>) -> Result<Report, Refused> {
    pull_account_kinds(fs, l, a, Kind::ALL, now)
}

/// [`pull_account`] of the kinds a Copy carries: the three game files always (as a Copy
/// always refreshed them), a folder kind only among `kinds`, so one the Copy leaves out
/// (unticked) is neither read nor its copy touched, and can't fail it.
pub fn pull_account_kinds(fs: &dyn Fs, l: &Layout, a: &AccountId, kinds: &[Kind], now: DateTime<Utc>) -> Result<Report, Refused> {
    let mut rep = Report::default();
    if !fs.root_ok() {
        return Err(Refused::NoRoot);
    }
    match crate::removed::try_read(fs, l) {
        Ok(removed) if removed.contains(a) => return Err(Refused::UnknownAccount(a.key())),
        Ok(_) => {}
        Err(e) => {
            rep.fail(format!("Could not read {}, nothing was copied: {}", crate::settings::FILE, why(&e)));
            return Ok(rep);
        }
    }
    if let Err(why) = discovered_or_why(&discover(fs, l), a, "copied")? {
        rep.fail(why);
        return Ok(rep);
    }
    let kinds: Vec<Kind> = Kind::ALL.iter().copied().filter(|k| k.single().is_some() || kinds.contains(k)).collect();
    pull_one(fs, l, a, &kinds, now, &mut None, &mut rep);
    crate::retention::after(fs, l, &mut rep);
    Ok(rep)
}

/// Whether `a` is among the accounts `d` found: `Ok(Ok(()))`; `Ok(Err(line))` when it
/// isn't but its place couldn't be fully listed (the line says so, and that nothing was
/// `done`); else `UnknownAccount`.
pub(crate) fn discovered_or_why(d: &crate::accounts::Discovered, a: &AccountId, done: &str) -> Result<Result<(), String>, Refused> {
    if d.accounts.contains(a) {
        return Ok(Ok(()));
    }
    match d.failed.iter().find(|(p, _)| *p == a.place) {
        Some((place, e)) => Ok(Err(format!("Could not read the accounts on {}, nothing was {done}: {e}", place.label()))),
        None => Err(Refused::UnknownAccount(a.key())),
    }
}

/// Writes the `kinds` of working copies into the game folders of `to`. Refused as a
/// whole, with nothing written, without root, while the game runs or if a target isn't a
/// discovered account
/// (of a place `allowed` accepts), so no account folder is ever made. A file the
/// target's folder doesn't have is created there from the copy (through the same
/// write, permissions and SELinux fix as any other), or skipped if there is no copy
/// either; a missing copy of a file the target has is a failure for that file. A copy
/// that can't be read or looks damaged (see `looks_damaged`) stops its target: nothing of that
/// account is written, and the line names the file and why. A file that would get its own bytes is left
/// alone ("Unchanged"). A removed target is skipped without a word (the editor doesn't
/// offer it). Each target's sync record is brought in line with the files it now has as
/// pushed (see `record_synced`). The game is checked again before each target after the
/// first: once it runs (or the check fails), no further target is written, and a failed
/// line says so. A folder kind mirrors the source's copy folder only when it has at
/// least one file: its files written, then each game file of the kind the copy lacks
/// removed (after the account's snapshot; nothing removed when one of its files wasn't
/// written). A source copy with none of its files, or no such folder (a copy an older
/// version pulled: a line says so), leaves the target's own as they are; a target folder
/// that can't be listed gets nothing of the kind, a failed line saying why.
#[allow(clippy::too_many_arguments)]
fn push_to(
    fs: &dyn Fs,
    l: &Layout,
    src: &PushSource,
    to: &[AccountId],
    kinds: &[Kind],
    allowed: fn(Place) -> bool,
    now: DateTime<Utc>,
    ok: &Versions,
) -> Result<Report, Refused> {
    // Without root nothing below can be read (the game check would say "running").
    if !fs.root_ok() {
        return Err(Refused::NoRoot);
    }
    ensure_closed(fs)?;
    let mut rep = Report::default();
    let removed = match crate::removed::try_read(fs, l) {
        Ok(r) => r,
        Err(e) => {
            rep.fail(format!("Could not read {}, nothing was copied: {}", crate::settings::FILE, why(&e)));
            return Ok(rep);
        }
    };
    let discovered = discover(fs, l);
    // A target on a place that couldn't be listed isn't "unknown": it couldn't be checked.
    for t in to.iter().filter(|t| !removed.contains(t)) {
        if let Some((place, e)) = discovered.failed.iter().find(|(p, _)| *p == t.place) {
            rep.fail(format!("Could not read the accounts on {}, nothing was copied: {e}", place.label()));
            return Ok(rep);
        }
    }
    let known = discovered.accounts;
    let mut targets: Vec<&AccountId> = Vec::new();
    for t in to.iter().filter(|t| !removed.contains(t)) {
        if !allowed(t.place) || !known.contains(t) {
            return Err(Refused::UnknownAccount(t.key()));
        }
        if !targets.contains(&t) {
            targets.push(t);
        }
    }
    if targets.is_empty() {
        rep.fail("No target accounts chosen".into());
    }
    // Every copy is read first: one that looks damaged stops its target before anything
    // of it is written. One source's copies are read once for all its targets.
    let mut shared: Option<(Copies, Vec<Kind>)> = None;
    for (i, &t) in targets.iter().enumerate() {
        // The user may start the game during a copy to several accounts: this target and
        // every one after it are not copied, each with its own line.
        if i > 0 {
            if let Err(r) = ensure_closed(fs) {
                let why = match r {
                    Refused::GameRunning => "the game is running".to_string(),
                    r => r.to_string(),
                };
                targets[i..].iter().for_each(|t| rep.fail(format!("{}: not copied: {why}", t.key())));
                break;
            }
        }
        let from = match src {
            PushSource::Each => t,
            PushSource::From(a) => a,
        };
        let base = t.base(l).expect("discovered accounts have a base");
        let label = format!("{} client", t.key());
        // The target's folders, and the copy's not read yet, listed at once.
        let mut bases = vec![base.clone()];
        if matches!(src, PushSource::Each) || shared.is_none() {
            bases.push(l.current_copies(from));
        }
        list_folders_once(fs, kinds, &bases);
        let own;
        let (srcs, no_folder): &(Copies, Vec<Kind>) = match src {
            PushSource::From(_) => shared.get_or_insert_with(|| read_copies(fs, l, from, kinds)),
            PushSource::Each => {
                own = read_copies(fs, l, from, kinds);
                &own
            }
        };
        let srcs = match push_data(fs, &base, t, from, srcs, ok) {
            Ok((srcs, refused)) => {
                refused.into_iter().for_each(|line| rep.fail(line));
                srcs
            }
            Err(line) => {
                rep.fail(line);
                continue;
            }
        };
        let (srcs, mirrors) = folder_mirrors(fs, &base, t, from, srcs, no_folder, kinds, l, &mut rep);
        // The names each folder kind's files are carried under.
        let carried: Vec<(Kind, RelName)> = srcs.iter().map(|(k, n, _, _)| (*k, n.clone())).collect();
        let mut failed: Vec<Kind> = Vec::new();
        let mut snap = GameSnapshot::of(l, t, Origin::CopyFrom(from.clone())).expect("discovered accounts have a base");
        let mut done: Vec<SyncedNow> = Vec::new();
        for (kind, name, src, data) in srcs {
            let dst = name.path_in(&base);
            // Only a target that is surely missing is created; one whose check failed is
            // written over, if at all, only after a backup, which then fails first. A
            // folder kind's is missing when its folder's listing hasn't it.
            let missing = match mirrors.iter().find(|(k, _)| *k == kind) {
                Some((_, game)) => !game.contains(&name),
                None => matches!(fs.info(&dst), Ok(None)),
            };
            let data = match data {
                Some(d) => d,
                None if missing => {
                    skipped(&mut rep, t, &name);
                    continue;
                }
                None => {
                    rep.fail(format!("{}: {name} not copied: there is no copy {} to copy from, so the game's own is kept", t.key(), shown(&src)));
                    failed.push(kind);
                    continue;
                }
            };
            let ends = (End::Copy { account: from.clone(), path: src.clone() }, End::Game { account: t.clone(), name: name.clone() });
            if put(fs, ends, &dst, &data, &label, &l.sync_dir, Before::Snapshot(&mut snap), now, &mut rep, missing) {
                // Another account's copy leaves this account's own copy as it was.
                let h = sync_hash(&name, &data);
                done.push((name, h, (from == t).then_some(h)));
            } else {
                failed.push(kind);
            }
        }
        // Each folder kind carried whole: the game files of it the copy lacks go, once
        // backed up; from the account's own copy, their lines go too (neither the game nor
        // the copy has them now); from another account's, their lines say the game file is
        // gone (the target's copy of it is untouched).
        let (mut gone, mut game_gone): (Vec<RelName>, Vec<RelName>) = (Vec::new(), Vec::new());
        for (kind, game) in mirrors.into_iter().filter(|(k, _)| !failed.contains(k)) {
            let extra: Vec<RelName> = game.into_iter().filter(|g| !carried.iter().any(|(k, n)| *k == kind && n == g)).collect();
            let at = |n: &RelName| End::Game { account: t.clone(), name: n.clone() };
            let removed = if from == t { &mut gone } else { &mut game_gone };
            remove_kind_files(fs, &base, &extra, &at, Before::Snapshot(&mut snap), now, &l.sync_dir, &mut rep, removed);
        }
        record_synced_with(fs, l, t, &done, &gone, &game_gone, &mut rep);
    }
    Ok(rep)
}

/// Each folder kind of `kinds` a push of `srcs` (`from`'s copies) to `t` (game folder
/// `base`) mirrors (see `push_to`), and `srcs` without the files of those it leaves out:
/// a kind whose copy has no file (none, or no folder: `no_folder`, a line saying so for
/// another account's copy) is
/// left as the target has it, and so is one whose target folder can't be listed (a
/// failed line). Each mirrored kind comes with the names of its files in the target's
/// game folder now.
#[allow(clippy::too_many_arguments)]
fn folder_mirrors(fs: &dyn Fs, base: &Path, t: &AccountId, from: &AccountId, mut srcs: PushData, no_folder: &[Kind], kinds: &[Kind], l: &Layout, rep: &mut Report) -> (PushData, Vec<(Kind, Vec<RelName>)>) {
    let mut mirrors = Vec::new();
    for &kind in Kind::ALL.iter().filter(|k| k.single().is_none() && kinds.contains(k)) {
        if !srcs.iter().any(|(k, _, _, d)| *k == kind && d.is_some()) {
            // Said for a Copy from another account, whose user expects its highlights to go
            // along; an account's own copy pushed back leaves its game as it is anyway.
            if let (true, true, Shape::Folder { dir, .. }) = (from != t, no_folder.contains(&kind), kind.shape()) {
                rep.ok(format!(
                    "{}: {} not copied: the copy {} has no such folder (an older version's), so {}'s own are kept",
                    t.key(),
                    kind.shown(),
                    shown(&l.current_copies(from).join(dir)),
                    t.key()
                ));
            }
            srcs.retain(|(k, ..)| *k != kind);
            continue;
        }
        match names_of(fs, &kind.shape(), base) {
            Ok(game) => mirrors.push((kind, game)),
            Err((dir, e)) => {
                rep.fail(format!("{}: {} not copied: could not read {}: {}", t.key(), kind.shown(), shown(&dir), why(&e)));
                srcs.retain(|(k, ..)| *k != kind);
            }
        }
    }
    (srcs, mirrors)
}

/// One account's copies, read: each file's kind, name, path and bytes (`None`: no copy).
/// `Err`: a copy folder (its path) couldn't be listed.
type Copies = Result<Vec<(Kind, RelName, PathBuf, Bytes)>, (PathBuf, io::Error)>;

/// `from`'s copies of `kinds` (in `Kind::ALL` order, each kind's by name; a one-file
/// kind's whether there or not), read; and the folder kinds among them whose copy folder
/// is missing (a copy an older version pulled), which is not "it had none".
fn read_copies(fs: &dyn Fs, l: &Layout, from: &AccountId, kinds: &[Kind]) -> (Copies, Vec<Kind>) {
    let dir = l.current_copies(from);
    let mut no_folder = Vec::new();
    let mut read = || {
        let mut out = Vec::new();
        for &k in Kind::ALL.iter().filter(|k| kinds.contains(k)) {
            let shape = k.shape();
            let names = match shape {
                Shape::One(_) => names_of(fs, &shape, &dir)?,
                Shape::Folder { dir: sub, .. } => match folder_state(fs, &shape, &dir) {
                    Ok(Some(n)) => n,
                    Ok(None) => {
                        no_folder.push(k);
                        Vec::new()
                    }
                    Err(e) => return Err((dir.join(sub), e)),
                },
            };
            if k.single().is_some() {
                for name in names {
                    let p = l.current_rel(from, &name);
                    let d = read_if_there(fs, &p);
                    out.push((k, name, p, d));
                }
                continue;
            }
            // A folder's files, listed: read in one batch (one that went since is none).
            let paths: Vec<PathBuf> = names.iter().map(|n| l.current_rel(from, n)).collect();
            let mut read = fs.read_many(&paths).into_iter();
            for (name, p) in names.into_iter().zip(paths.iter().cloned()) {
                let d = match read.next().unwrap_or_else(|| Err(io::Error::other("no answer"))) {
                    Ok(d) => Ok(Some(d)),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
                    Err(e) => Err(e),
                };
                out.push((k, name, p, d));
            }
        }
        Ok(out)
    };
    let copies = read();
    (copies, no_folder)
}

/// Each file a push writes: its kind, name, its copy's path and the bytes (`None`: no copy).
type PushData = Vec<(Kind, RelName, PathBuf, Option<Vec<u8>>)>;

/// The game's preferences2.dat, the one whose account name a push from another account keeps.
const PREFS: Kind = Kind::File(FileKind::Preferences2);

/// What a file in a version bankstander doesn't know lacks to be used, as a line says it.
pub(crate) fn unusable_text(u: &Unusable) -> String {
    if u.clean {
        format!("is version {}, not accepted for editing yet", u.version)
    } else {
        format!("is version {} and doesn't read cleanly", u.version)
    }
}

/// What a push of `srcs`, `from`'s copies, writes to `t`'s game folder `base`: each file's
/// kind, name, its copy's path, and the bytes (`None`: no copy), another account's
/// preferences2.dat with `t`'s own name; and the failed line of each file it leaves out.
/// `Err` is the failed line of a target that gets nothing: a copy (or copy folder) that
/// can't be read, looks damaged, or is in a version `ok` doesn't allow (see
/// `Versions::check`), or an account name that can't be kept. A game file is never
/// written over when it is in a version `ok` doesn't allow, or in another version than
/// its copy (a push never changes an account's file version): that file is left out. Worked out before anything is written; the conflict
/// check uses it too (see `copy_conflicts`).
fn push_data(fs: &dyn Fs, base: &Path, t: &AccountId, from: &AccountId, srcs: &Copies, ok: &Versions) -> Result<(PushData, Vec<String>), String> {
    let unread = |p: &Path, e: &io::Error| format!("{}: nothing copied: the copy {} could not be read: {}", t.key(), shown(p), why(e));
    let srcs = srcs.as_ref().map_err(|(p, e)| unread(p, e))?;
    let mut out = Vec::new();
    for (k, n, p, d) in srcs {
        let data = match d {
            Err(e) => return Err(unread(p, e)),
            Ok(Some(d)) => match kind_damage(*k, n, d, true) {
                Some(how) => return Err(format!("{}: nothing copied: the copy {} looks damaged ({how})", t.key(), shown(p))),
                None => match ok.check_kind(*k, d) {
                    Err(u) => return Err(format!("{}: nothing copied: the copy {} {}", t.key(), shown(p), unusable_text(&u))),
                    Ok(()) => Some(d.clone()),
                },
            },
            Ok(None) => None,
        };
        out.push((*k, n.clone(), p.clone(), data));
    }
    // A game file the copy would write over: one in a version it may not be read in, or
    // in another version than the copy, is left out.
    let mut refused: Vec<(RelName, String)> = Vec::new();
    let mut targets = Vec::new();
    // A folder kind's game files in one batch (they have no version; read for the
    // unchanged check before each write).
    let folder: Vec<PathBuf> = out.iter().filter(|(k, ..)| k.single().is_none()).map(|(_, n, ..)| n.path_in(base)).collect();
    let mut folder_read = if folder.is_empty() { Vec::new() } else { fs.read_many(&folder) }.into_iter();
    for (k, name, _, data) in &out {
        let dst = name.path_in(base);
        let read = if k.single().is_none() { folder_read.next().unwrap_or_else(|| Err(io::Error::other("no answer"))) } else { fs.read(&dst) };
        let game = match read {
            Ok(b) => Some(b),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) if *k == PREFS && from != t && data.is_some() => {
                return Err(format!("{}: nothing copied: could not read {} for its account name: {}", t.key(), shown(&dst), why(&e)))
            }
            // Written over, if at all, only after a backup, which then fails first.
            Err(_) => None,
        };
        // Only a game file has a version (`Kind::single`).
        if let (Some(data), Some(on_disk), Some(fk)) = (data, &game, k.single()) {
            // A damaged game file has no version: the copy mends it. A push runs with the
            // game closed (see `looks_damaged_at_rest`).
            if looks_damaged_at_rest(fk, on_disk).is_none() {
                let (copy_v, game_v) = (version_of(fk, data), version_of(fk, on_disk));
                let why = match ok.check(fk, on_disk) {
                    // Another account's preferences2.dat takes this one's name from it.
                    Err(u) if !u.clean && *k == PREFS && from != t => {
                        return Err(format!("{}: nothing copied: could not keep the account name of {}: it {}", t.key(), shown(&dst), unusable_text(&u)))
                    }
                    Err(u) => Some(format!("the game's {}", unusable_text(&u))),
                    Ok(()) if !same_version(&copy_v, &game_v) => Some(format!("the game's is version {game_v}; the copy is version {copy_v}")),
                    Ok(()) => None,
                };
                if let Some(why) = why {
                    refused.push((name.clone(), format!("{}: {name} not copied: {why}", t.key())));
                }
            }
        }
        targets.push(game);
    }
    let mut kept = Vec::new();
    let mut prefs_target = None;
    for ((k, n, p, data), game) in out.into_iter().zip(targets) {
        if refused.iter().any(|(r, _)| *r == n) {
            continue;
        }
        if k == PREFS {
            prefs_target = Some(game);
        }
        kept.push((k, n, p, data));
    }
    let refused = refused.into_iter().map(|(_, line)| line).collect();
    // Another account's preferences2.dat keeps this account's own name, so a name that
    // can't be read stops the whole account.
    if from == t {
        return Ok((kept, refused));
    }
    if let Some((_, n, p, Some(data))) = kept.iter_mut().find(|(k, ..)| *k == PREFS) {
        let dst = n.path_in(base);
        let target = prefs_target.flatten();
        *data = with_name_of(data, target.as_deref(), ok)
            .map_err(|e| format!("{}: nothing copied: could not keep the account name of {} or {}: {e}", t.key(), shown(&dst), shown(p)))?;
    }
    Ok((kept, refused))
}

/// Pushes working copies to the phone accounts `to` (see `PushSource`).
pub fn push(fs: &dyn Fs, l: &Layout, src: &PushSource, to: &[AccountId], kinds: &[Kind], now: DateTime<Utc>, ok: &Versions) -> Result<Report, Refused> {
    with_retention(fs, l, push_to(fs, l, src, to, kinds, |p| p.is_phone(), now, ok))
}

/// `result`, after backup retention pruned what its backups put beyond the setting
/// (see `retention::after`).
fn with_retention(fs: &dyn Fs, l: &Layout, result: Result<Report, Refused>) -> Result<Report, Refused> {
    let mut rep = result?;
    crate::retention::after(fs, l, &mut rep);
    Ok(rep)
}

/// Pushes working copies to the PC accounts `to`.
pub fn push_pc(fs: &dyn Fs, l: &Layout, src: &PushSource, to: &[AccountId], kinds: &[Kind], now: DateTime<Utc>, ok: &Versions) -> Result<Report, Refused> {
    l.pc_users.as_deref().ok_or(Refused::NoPcClient)?;
    with_retention(fs, l, push_to(fs, l, src, to, kinds, |p| p == Place::Pc, now, ok))
}

/// The bytes of `p` for a conflict check (`None`: missing). A read that fails is never
/// "missing": it goes into `found` as a file that could not be checked, and `Err(())`
/// tells the caller to go on with the next file.
fn read_checked(fs: &dyn Fs, p: &Path, a: &AccountId, kind: Kind, found: &mut Found) -> Result<Option<Vec<u8>>, ()> {
    read_if_there(fs, p).map_err(|e| found.unchecked.push(Unchecked { account: a.clone(), kind, why: why(&e) }))
}

/// The game files of `targets` a copy of `from`'s settings would replace although they
/// changed since the last sync: each whose game file differs from its recorded game hash
/// and from what the copy would write (see `synced`). A file without a record line, an
/// account with no usable record, a file the copy would not write, and every file of a
/// target the push refuses as a whole (see `push_data`) are never flagged. A game file
/// that can't be read is listed as not checked (`Found::unchecked`). Reads only; refused
/// without root.
///
/// A copy is `pull_account` of `from`, then a push of its copy: what the push writes is what that pull leaves in the
/// copy, so each file is compared with `from`'s game file, or, where the pull keeps the
/// copy as it is (the game file missing or damaged), with the copy. A game file of `from`
/// that can't be read stops the copy before the push, so nothing is flagged for it.
/// Only `kinds` are looked at: the files the push is given (see [`push`]).
///
/// A copy from a copy (`from_copy`: a source with no game folder on this device, a phone
/// account's copy on the desktop, a PC account's on the phone) pushes the copy as it is,
/// without a pull: each file is compared with the copy, the same flag the run is given.
///
/// A folder kind is compared as a whole (one conflict for it, see `target_conflicts`),
/// by the names the pull leaves in the copy: the source's game folder's files when they
/// can all be read and none looks damaged (the pull mirrors them), else the copy's.
pub fn copy_conflicts(fs: &dyn Fs, l: &Layout, from: &AccountId, targets: &[AccountId], kinds: &[Kind], ok: &Versions, from_copy: bool) -> Result<Found, Refused> {
    if !fs.root_ok() {
        return Err(Refused::NoRoot);
    }
    // Copied from the copy (the run pushes it as it is): compared with it, whatever game
    // folder of the source is here.
    let pulled = from.base(l).filter(|_| !from_copy);
    // With a pull first, a folder kind is the game's (its copy read only if the pull
    // keeps it).
    let read: Vec<Kind> = kinds.iter().copied().filter(|k| pulled.is_none() || k.single().is_some()).collect();
    let (copies, _) = read_copies(fs, l, from, &read);
    let srcs: Copies = match pulled {
        None => copies,
        Some(base) => copies.map(|files| {
            let mut out: Vec<(Kind, RelName, PathBuf, Bytes)> = files
                .into_iter()
                .map(|(k, n, p, d)| match read_if_there(fs, &n.path_in(&base)) {
                    Ok(Some(game)) if kind_damage(k, &n, &game, true).is_none() => (k, n, p, Ok(Some(game))),
                    Ok(_) => (k, n, p, d),
                    Err(e) => (k, n, p, Err(e)),
                })
                .collect();
            for &k in Kind::ALL.iter().filter(|k| k.single().is_none() && kinds.contains(k)) {
                let pulled = read_set(fs, &k.shape(), &base).ok().filter(|set| set.iter().all(|(n, d)| kind_damage(k, n, d, false).is_none()));
                match pulled {
                    Some(set) => out.extend(set.into_iter().map(|(n, d)| (k, n.clone(), l.current_rel(from, &n), Ok(Some(d))))),
                    // The pull keeps the copy as it is.
                    None => out.extend(files_of(fs, l, from, k)),
                }
            }
            out
        }),
    };
    let mut found = Found::default();
    for t in distinct(targets) {
        target_conflicts(fs, l, t, from, &srcs, ok, &mut found);
    }
    Ok(found)
}

/// `from`'s copies of folder kind `k`, read (none when its folder can't be listed: the
/// push then stops that target, so nothing of it is flagged).
fn files_of(fs: &dyn Fs, l: &Layout, from: &AccountId, k: Kind) -> Vec<(Kind, RelName, PathBuf, Bytes)> {
    let names = names_of(fs, &k.shape(), &l.current_copies(from)).unwrap_or_default();
    names
        .into_iter()
        .map(|n| {
            let p = l.current_rel(from, &n);
            let d = read_if_there(fs, &p);
            (k, n, p, d)
        })
        .collect()
}

/// `targets` without repeats, in order.
fn distinct(targets: &[AccountId]) -> Vec<&AccountId> {
    let mut seen: Vec<&AccountId> = Vec::new();
    for t in targets {
        if !seen.contains(&t) {
            seen.push(t);
        }
    }
    seen
}

/// Adds to `found` the game files of `t` a push of `srcs` (`from`'s) would replace
/// although they changed since the last sync (see `copy_conflicts`). A folder kind is
/// one whole: flagged once when the target's files of it (their names and content) are
/// not what its record says they were at the last sync, and not what the push would
/// leave; never when the source has none of its files (the push leaves the kind alone)
/// or the record has no line of it (never synced).
fn target_conflicts(fs: &dyn Fs, l: &Layout, t: &AccountId, from: &AccountId, srcs: &Copies, ok: &Versions, found: &mut Found) {
    let Some(base) = t.base(l) else { return };
    let names: Vec<&RelName> = srcs.as_ref().map(|v| v.iter().map(|(_, n, _, _)| n).collect()).unwrap_or_default();
    let record = crate::synced::read_merged(fs, l, t, names);
    if record.is_empty() {
        return;
    }
    let Ok((data, _)) = push_data(fs, &base, t, from, srcs, ok) else { return };
    for &kind in crate::kind::FOLDER_KINDS {
        let carried: Vec<(&RelName, &Vec<u8>)> = data.iter().filter(|(k, ..)| *k == kind).filter_map(|(_, n, _, d)| d.as_ref().map(|d| (n, d))).collect();
        let shape = kind.shape();
        // Never synced: no line of the kind. A line whose game file a run removed is not
        // the game's (its absence is no change).
        if carried.is_empty() || !record.keys().any(|n| shape.owns(n)) {
            continue;
        }
        let mut synced: Vec<(&RelName, u64)> = record.iter().filter(|(n, _)| shape.owns(n)).filter_map(|(n, s)| Some((n, s.game?))).collect();
        synced.sort();
        let game = match read_set(fs, &shape, &base) {
            Ok(g) => g,
            Err(e) => {
                found.unchecked.push(Unchecked { account: t.clone(), kind, why: why(&e) });
                continue;
            }
        };
        let now: Vec<(&RelName, u64)> = game.iter().map(|(n, d)| (n, sync_hash(n, d))).collect();
        let pushed = game.len() == carried.len() && carried.iter().all(|(n, d)| game.get(*n).is_some_and(|g| same_content(n, d, g)));
        if now != synced && !pushed {
            found.conflicts.push(Conflict { account: t.clone(), kind, side: Side::Game });
        }
    }
    for (kind, name, _, data) in data.into_iter().filter(|(k, ..)| k.single().is_some()) {
        let Some(was) = record.get(&name) else { continue };
        let Some(data) = data else { continue };
        let Ok(Some(game)) = read_checked(fs, &name.path_in(&base), t, kind, found) else { continue };
        if Some(sync_hash(&name, &game)) == was.game {
            continue;
        }
        if !same_content(&name, &data, &game) {
            found.conflicts.push(Conflict { account: t.clone(), kind, side: Side::Game });
        }
    }
}

/// Writes the edited `files` and the edited Highlights files `highlights` (each named
/// `Highlights/<file>`; only those the edits touch) to `target`, backing up what it
/// overwrites; a file that already holds its bytes is left alone ("Unchanged"; a
/// Highlights file holding the same lines in another order too). A game target backs up
/// every game file of the account first, as one set, makes a missing `Highlights/` as the
/// game would (`Fs::create_game_dir`), brings its copy in `current/<key>/` in line, and
/// each file whose game file and copy both end up holding the saved bytes gets its sync
/// record line (`synced.txt`, or the Highlights record for a Highlights file); see
/// `write_to_game`. A save to a folder backs up the files it overwrites as one set, the
/// folder's whole Highlights set with them when it writes a Highlights file (a restore of
/// that set puts back exactly the files there were), makes a missing `Highlights/`
/// (`Fs::create_game_dir` in a folder the game writes, see
/// `SaveTarget::needs_game_closed`), and leaves the record alone. Refused, with nothing
/// written, without root (`NoRoot`) and while the game runs (`GameRunning`) for a game
/// target or a folder that is a PC client account folder (see
/// `Layout::is_pc_account_dir`). A file is never written in a version `ok` doesn't
/// allow, nor over a file now in another version (see `VersionRule::Keep`): checked at
/// the write, whatever happened since the editor's own check, and the line says why.
/// Backup retention prunes afterwards (see `retention::after`).
pub fn save_profile(
    fs: &dyn Fs,
    l: &Layout,
    target: &SaveTarget,
    files: &[(FileKind, Vec<u8>)],
    highlights: &[(RelName, Vec<u8>)],
    now: DateTime<Utc>,
    ok: &Versions,
) -> Result<Report, Refused> {
    debug_assert!(highlights.iter().all(|(n, _)| folder_kind_of(n) == Some(Kind::Highlights)), "not a Highlights file");
    with_retention(fs, l, save_files(fs, l, target, files, highlights, now, ok))
}

/// [`save_profile`]'s writes.
fn save_files(
    fs: &dyn Fs,
    l: &Layout,
    target: &SaveTarget,
    files: &[(FileKind, Vec<u8>)],
    highlights: &[(RelName, Vec<u8>)],
    now: DateTime<Utc>,
    ok: &Versions,
) -> Result<Report, Refused> {
    let mut rep = Report::default();
    match target {
        SaveTarget::Folder { dir, backup_dir } => {
            // The PC client writes its account folders on exit, over anything saved there.
            let game_rules = target.needs_game_closed(l);
            if game_rules {
                ensure_closed(fs)?;
            }
            // Each file to write, and what it overwrites: those backed up as one set first.
            let mut writes: Vec<(&Vec<u8>, PathBuf, String)> = Vec::new();
            let mut over: Vec<(RelName, Vec<u8>)> = Vec::new();
            let all = files.iter().map(|(k, d)| (RelName::of(*k), d)).chain(highlights.iter().map(|(n, d)| (n.clone(), d)));
            for (name, data) in all {
                let dst = name.path_in(dir);
                let Some(disk) = checked_disk(fs, &dst, &name, data, VersionRule::Keep(ok), &mut rep, "") else { continue };
                if disk.as_deref().is_some_and(|d| same_content(&name, d, data)) {
                    rep.ok(format!("Unchanged: {name}"));
                    continue;
                }
                over.extend(disk.map(|d| (name.clone(), d)));
                writes.push((data, dst, name.to_string()));
            }
            // A Highlights file written: the folder's whole set is backed up, so a restore
            // of it (exact for a folder kind) puts back every file there was.
            let hl_shape = Kind::Highlights.shape();
            let hl_dir = match &hl_shape {
                Shape::Folder { dir: sub, .. } => dir.join(sub),
                Shape::One(_) => dir.clone(),
            };
            let writes_hl = writes.iter().any(|(_, dst, _)| dst.parent() == Some(hl_dir.as_path()));
            // A folder with none of them yet is backed up as having none, so a restore of
            // the set takes out the files this save makes.
            let mut none: Vec<Kind> = Vec::new();
            if writes_hl {
                match read_set(fs, &hl_shape, dir) {
                    Ok(set) => {
                        over.retain(|(n, _)| folder_kind_of(n) != Some(Kind::Highlights));
                        if set.is_empty() {
                            none.push(Kind::Highlights);
                        }
                        over.extend(set);
                    }
                    Err(e) => {
                        rep.fail(format!("Could not read {} to back it up, so none was written: {}", shown(&hl_dir), why(&e)));
                        return Ok(rep);
                    }
                }
            }
            let set: Vec<(RelName, &[u8])> = over.iter().map(|(n, d)| (n.clone(), d.as_slice())).collect();
            match crate::backup::back_up_with_none(fs, backup_dir, &set, &none, now, &Origin::Save) {
                Ok(backs) => backs.into_iter().for_each(|b| rep.backup(b, &l.sync_dir)),
                Err(e) => {
                    rep.fail(format!("Could not back up the files into {}, so none was written: {}", shown(backup_dir), why(&e)));
                    return Ok(rep);
                }
            }
            // Its Highlights folder, made after the backup when missing: as the game makes
            // it in a folder the game writes.
            let mut hl_ready = true;
            if writes_hl && !matches!(fs.is_dir(&hl_dir), Ok(true)) {
                let made = if game_rules { fs.create_game_dir(&hl_dir) } else { fs.create_dir_all(&hl_dir) };
                if let Err(e) = made {
                    rep.fail(format!("{} could not be made: {}", shown(&hl_dir), why(&e)));
                    hl_ready = false;
                }
            }
            for (data, dst, name) in writes {
                if !hl_ready && dst.parent() == Some(hl_dir.as_path()) {
                    continue;
                }
                write_target(fs, End::Edited(name), End::File(dst.clone()), &dst, data, "folder", &l.sync_dir, Before::Nothing, now, &mut rep);
            }
        }
        SaveTarget::Game(a) => {
            let mut game: Vec<GameFile> = files.iter().map(|(k, d)| (RelName::of(*k), End::Edited(k.file_name().into()), d.as_slice())).collect();
            game.extend(highlights.iter().map(|(n, d)| (n.clone(), End::Edited(n.to_string()), d.as_slice())));
            write_to_game(fs, l, a, &game, &[], now, VersionRule::Keep(ok), &Origin::Save, &mut rep)?;
        }
    }
    Ok(rep)
}

/// What is on disk at `dst` before `data`, the file `name`, is written over it (`None`:
/// missing), when `rule` allows that write (see `versions::version_guard`). Otherwise, or
/// if `dst` can't be read, a failed line (its text after `prefix`) says why and it is
/// `None`: nothing is backed up or written.
fn checked_disk(fs: &dyn Fs, dst: &Path, name: &RelName, data: &[u8], rule: VersionRule, rep: &mut Report, prefix: &str) -> Option<Option<Vec<u8>>> {
    guard_disk(fs.read(dst), dst, name, data, rule, rep, prefix)
}

/// [`checked_disk`] of `read`, what reading `dst` gave.
fn guard_disk(read: io::Result<Vec<u8>>, dst: &Path, name: &RelName, data: &[u8], rule: VersionRule, rep: &mut Report, prefix: &str) -> Option<Option<Vec<u8>>> {
    // A read says a missing file is missing (never for a read that failed otherwise).
    let disk = match read {
        Ok(d) => Some(d),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => {
            rep.fail(format!("{prefix}Could not read {}, not overwriting it: {}", shown(dst), why(&e)));
            return None;
        }
    };
    match crate::versions::version_guard(rule, name, disk.as_deref(), data) {
        Ok(()) => Some(disk),
        Err(line) => {
            rep.fail(format!("{prefix}{line}"));
            None
        }
    }
}

/// One file written to a game folder: its name, where its bytes come from (for the
/// report) and the bytes.
pub(crate) type GameFile<'a> = (RelName, End, &'a [u8]);

/// Writes `files` to `a`'s game folder, backing up each game file it overwrites (one
/// set), and brings `a`'s copy in `current/<key>/` in line for those kinds only (a copy
/// file edited since its sync backed up first, see `CopyEdits`): the copy mirrors only the kinds last written through it, so
/// no other kind of it is read or written. A game file that already holds its bytes is
/// left alone ("Unchanged"), and only its copy brought in line (an account with copies).
/// Each file whose game file and copy both end up holding the bytes gets its sync record
/// line. A file `rule` doesn't let be written over is left alone, its copy too, and a
/// failed line says why (see `versions::version_guard`); the game file is read once for
/// that and for "unchanged", before its backup. Refused, with nothing written, without
/// root and while the game runs, and for a PC account without the PC client
/// (`NoPcClient`). Its backup sets record `origin` (the Save or Restore writing).
///
/// Each folder kind of `exact` is written exactly as `files` hold it, none of its files
/// included (a restore of "none"): its game files `files` lack are removed after the
/// snapshot, and so are its copy files (an account with copies; their record lines go).
/// Its game folder is listed before anything is written: one that can't be gets nothing
/// of the kind written or removed (a failed line says so). A kind with a file that
/// wasn't written has nothing of it removed there.
#[allow(clippy::too_many_arguments)]
pub(crate) fn write_to_game(fs: &dyn Fs, l: &Layout, a: &AccountId, files: &[GameFile], exact: &[Kind], now: DateTime<Utc>, rule: VersionRule, origin: &Origin, rep: &mut Report) -> Result<(), Refused> {
    let base = a.base(l).ok_or(Refused::NoPcClient)?;
    ensure_closed(fs)?;
    let label = format!("{} client", a.key());
    // Every game file of the account is backed up, as one set, before the first write;
    // the copy only for edits of its own.
    let mut snap = GameSnapshot::of(l, a, origin.clone()).ok_or(Refused::NoPcClient)?;
    let backup_dir = l.backup_dir_for(a);
    let names: Vec<RelName> = files.iter().map(|f| f.0.clone()).collect();
    let mut kinds: Vec<Kind> = names.iter().filter_map(|n| Kind::owning(n).or_else(|| folder_kind_of(n))).collect();
    kinds.extend(exact.iter().copied().filter(|k| k.single().is_none()));
    let mut seen = Vec::new();
    kinds.retain(|k| !seen.contains(k) && {
        seen.push(*k);
        true
    });
    let mut edits = CopyEdits::of(fs, l, a, &backup_dir, &names, &kinds, origin.clone());
    list_folders_once(fs, exact, &[base.clone(), l.current_copies(a)]);
    // Each exact kind's game files now; one whose folder can't be listed is left alone.
    let mut mirrors: Vec<(Kind, Vec<RelName>)> = Vec::new();
    let mut blocked: Vec<Kind> = Vec::new();
    for &kind in Kind::ALL.iter().filter(|k| k.single().is_none() && exact.contains(k)) {
        match names_of(fs, &kind.shape(), &base) {
            Ok(game) => mirrors.push((kind, game)),
            Err((dir, e)) => {
                rep.fail(format!("{}: {} not written: could not read {}: {}", a.key(), kind.shown(), shown(&dir), why(&e)));
                blocked.push(kind);
            }
        }
    }
    let mut cur_ready = None;
    let mirror_label = current_label(a);
    // The files whose game file and copy both hold what was written.
    let mut done: Vec<SyncedNow> = Vec::new();
    // The kinds a game file, or a copy, of wasn't written.
    let (mut game_failed, mut copy_failed): (Vec<Kind>, Vec<Kind>) = (Vec::new(), Vec::new());
    let both = |name: &RelName, data: &[u8]| {
        let h = sync_hash(name, data);
        (name.clone(), h, Some(h))
    };
    // The game files written over, read in one batch: the version rule and "unchanged"
    // both use them, and the snapshot finds them read.
    let kind_of = |name: &RelName| Kind::owning(name).or_else(|| folder_kind_of(name));
    let open: Vec<&GameFile> = files.iter().filter(|(n, ..)| !kind_of(n).is_some_and(|k| blocked.contains(&k))).collect();
    let paths: Vec<PathBuf> = open.iter().map(|(n, ..)| n.path_in(&base)).collect();
    let mut read = if paths.is_empty() { Vec::new() } else { fs.read_many(&paths) }.into_iter();
    for (name, from, data) in open {
        let kind = kind_of(name);
        let disk = read.next().unwrap_or_else(|| Err(io::Error::other("not read")));
        let failed = |list: &mut Vec<Kind>| list.extend(kind);
        let dst = name.path_in(&base);
        let mirror = l.current_rel(a, name);
        let to_mirror = End::Copy { account: a.clone(), path: mirror.clone() };
        let Some(disk) = guard_disk(disk, &dst, name, data, rule, rep, &format!("{}: ", a.key())) else {
            failed(&mut game_failed);
            continue;
        };
        if disk.as_deref().is_some_and(|d| same_content(name, d, data)) {
            rep.ok(format!("Unchanged: {name}"));
            // An earlier write may have reached the game file but not the copy: an
            // account with copies gets this one brought in line.
            match fs.is_dir(&l.current_copies(a)) {
                Ok(true) => {
                    let brought = unchanged(fs, &mirror, name, data)
                        || (copy_folder(fs, &mirror, rep) && edits.before(fs, name, &mirror).is_some_and(|before| write_target(fs, from.clone(), to_mirror, &mirror, data, &mirror_label, &l.sync_dir, before, now, rep)));
                    if brought {
                        done.push(both(name, data));
                    } else {
                        failed(&mut copy_failed);
                    }
                }
                Ok(false) => {}
                Err(e) => {
                    rep.fail(format!("Could not check {}, so its copy was not brought in line: {}", shown(&l.current_copies(a)), why(&e)));
                    failed(&mut copy_failed);
                }
            }
            continue;
        }
        let to = End::Game { account: a.clone(), name: name.clone() };
        if !write_target(fs, from.clone(), to, &dst, data, &label, &l.sync_dir, Before::Snapshot(&mut snap), now, rep) {
            failed(&mut game_failed);
            continue;
        }
        if !*cur_ready.get_or_insert_with(|| ensure_current(fs, l, a, rep)) || !copy_folder(fs, &mirror, rep) {
            failed(&mut copy_failed);
            continue;
        }
        let Some(before) = edits.before(fs, name, &mirror) else { continue };
        if write_target(fs, from.clone(), to_mirror, &mirror, data, &mirror_label, &l.sync_dir, before, now, rep) {
            done.push(both(name, data));
        } else {
            failed(&mut copy_failed);
        }
    }
    // Each exact kind: the game files of it `files` lack go, once backed up, then its
    // copy files `files` lack (an account with copies).
    let mut gone: Vec<RelName> = Vec::new();
    // The game files removed: their lines say so, unless their copy goes too (`gone`).
    let mut game_gone: Vec<RelName> = Vec::new();
    let cur = l.current_copies(a);
    for (kind, game) in mirrors.into_iter().filter(|(k, _)| !game_failed.contains(k)) {
        let extra: Vec<RelName> = game.into_iter().filter(|g| !names.contains(g)).collect();
        let at = |n: &RelName| End::Game { account: a.clone(), name: n.clone() };
        if !remove_kind_files(fs, &base, &extra, &at, Before::Snapshot(&mut snap), now, &l.sync_dir, rep, &mut game_gone) || copy_failed.contains(&kind) {
            continue;
        }
        let shape = kind.shape();
        let Shape::Folder { dir: sub, .. } = shape else { continue };
        let copies = match fs.is_dir(&cur) {
            Ok(false) => continue,
            Ok(true) => folder_state(fs, &shape, &cur),
            Err(e) => Err(e),
        };
        let copies = match copies {
            Ok(Some(c)) => c,
            // Restored as "none" into an account with copies: its copy folder too.
            Ok(None) => match fs.create_dir_all(&cur.join(sub)) {
                Ok(()) => Vec::new(),
                Err(e) => {
                    rep.fail(format!("Could not create {}: {}", shown(&cur.join(sub)), why(&e)));
                    continue;
                }
            },
            Err(e) => {
                rep.fail(format!("Could not read {}, so its copy was not brought in line: {}", shown(&cur.join(sub)), why(&e)));
                continue;
            }
        };
        let extra: Vec<RelName> = copies.into_iter().filter(|c| !names.contains(c)).collect();
        let Some(first) = extra.first() else { continue };
        let Some(before) = edits.before(fs, first, &l.current_rel(a, first)) else { continue };
        let at = |n: &RelName| End::Copy { account: a.clone(), path: l.current_rel(a, n) };
        remove_kind_files(fs, &cur, &extra, &at, before, now, &l.sync_dir, rep, &mut gone);
    }
    game_gone.retain(|n| !gone.contains(n));
    record_synced_with(fs, l, a, &done, &gone, &game_gone, rep);
    Ok(())
}

/// Makes the folder of `copy`, a copy file in a folder kind's folder, when it is missing
/// (the account's copy folder is there); whether it is there now. A file of its own
/// (not in a subfolder) needs none.
fn copy_folder(fs: &dyn Fs, copy: &Path, rep: &mut Report) -> bool {
    let Some(dir) = copy.parent().filter(|d| d.file_name().and_then(|n| n.to_str()).is_some_and(|n| crate::kind::FOLDER_KINDS.iter().any(|k| matches!(k.shape(), Shape::Folder { dir, .. } if dir == n)))) else {
        return true;
    };
    match fs.is_dir(dir) {
        Ok(true) => true,
        _ => match fs.create_dir_all(dir) {
            Ok(()) => true,
            Err(e) => {
                rep.fail(format!("Could not create {}: {}", shown(dir), why(&e)));
                false
            }
        },
    }
}

/// "Back up now": backs up every game file of `a` as it is, as one set, unless the newest
/// set already holds the same kinds with the same bytes: then none is made, and the
/// report names that set's files (`Subject::BackupThere`; see `backup::take_snapshot`), so
/// tapping it while nothing changes never pushes older backups out. Refused without root,
/// while the game runs and for an account with no game folder here (`UnknownAccount`; a
/// failed line when its place couldn't be listed). An account without any of the files
/// is a failed line. Backup retention prunes afterwards.
pub fn back_up_now(fs: &dyn Fs, l: &Layout, a: &AccountId, now: DateTime<Utc>) -> Result<Report, Refused> {
    ensure_closed(fs)?;
    let mut rep = Report::default();
    if let Err(why) = discovered_or_why(&discover(fs, l), a, "backed up")? {
        rep.fail(why);
        return Ok(rep);
    }
    let base = a.base(l).ok_or(Refused::NoPcClient)?;
    match crate::backup::take_snapshot(fs, &base, &l.backup_dir_for(a), now, &Origin::BackUpNow) {
        Ok(backs) if backs.is_empty() => rep.fail(format!("{}: none of its game files is there to back up", a.key())),
        Ok(backs) => backs.into_iter().for_each(|b| rep.backup(b, &l.sync_dir)),
        Err(e) => rep.fail(format!("Could not back up the game files of {}: {}", a.key(), why(&e))),
    }
    crate::retention::after(fs, l, &mut rep);
    Ok(rep)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::accounts::tests::{a, b, bytes, c, cur_file, game_file, layout, norm, now, pc_a, seed_current, seeded, SYNC};
    use crate::delete::tests::*;
    use crate::delete::{delete_account, delete_plan, DeleteParts};
    use crate::fs::MemFs;
    use crate::synced::content_hash;
    use std::io;

    /// Every discovered account of one side (`pc`: the PC's, else the phone's), except
    /// removed ones, pulled with `pull_account`, in one report: the setup many tests
    /// start from (copies and sync records as a sync leaves them).
    pub(crate) fn pull_side(fs: &dyn Fs, l: &Layout, now: DateTime<Utc>, pc: bool) -> Result<Report, Refused> {
        let removed = crate::removed::try_read(fs, l).unwrap_or_default();
        let mut rep = Report::default();
        for acct in discover(fs, l).accounts.into_iter().filter(|x| (x.place == Place::Pc) == pc && !removed.contains(x)) {
            rep.append(pull_account(fs, l, &acct, now)?);
        }
        Ok(rep)
    }

    /// [`pull_side`] of the phone.
    pub(crate) fn pull_all(fs: &dyn Fs, l: &Layout, now: DateTime<Utc>) -> Result<Report, Refused> {
        pull_side(fs, l, now, false)
    }

    /// [`pull_side`] of the PC.
    pub(crate) fn pull_all_pc(fs: &dyn Fs, l: &Layout, now: DateTime<Utc>) -> Result<Report, Refused> {
        pull_side(fs, l, now, true)
    }

    #[test]
    fn folder_named_like_an_account_backs_up_apart() {
        let sync = Some(Path::new("/s"));
        let backup_of = |dir: &str| match SaveTarget::for_folder(Path::new(dir), sync, None).unwrap().0 {
            SaveTarget::Folder { backup_dir, .. } => backup_dir,
            t => panic!("{t:?}"),
        };
        let root = Path::new("/s").join("osrs_backups");
        assert_eq!(backup_of("/home/Desktop/u0-123"), root.join("folder-u0-123"));
        assert_eq!(backup_of("/x/current/other/u0-123"), root.join("folder-u0-123"));
        assert_eq!(backup_of("/x/users/123"), root.join("pc-123"), "the PC game folder");
        assert!(AccountId::from_key("folder-u0-123").is_none(), "never an account's backups");
    }

    #[test]
    fn opened_folder_backs_up_under_its_own_name() {
        // Any folder outside current/<key>/, current/ itself included, is saved as it is
        // (the game's names) and backs up under its own name.
        for (dir, backup) in [("/elsewhere/stuff", "stuff"), ("/x/bankstander/current", "current")] {
            let (t, l) = SaveTarget::for_folder(Path::new(dir), Some(Path::new("/s")), None).unwrap();
            let SaveTarget::Folder { dir: d, backup_dir } = &t else { panic!() };
            assert_eq!(d, Path::new(dir));
            assert_eq!(backup_dir, &Path::new("/s").join("osrs_backups").join(backup));
            assert_eq!(l.sync_dir, Path::new("/s"));
        }
    }

    #[test]
    fn account_current_folder_uses_its_own_backups() {
        const ALT: &str = "u0-1234567890123456789";
        let dir = Path::new("/x/bankstander/current").join(ALT);
        let (t, l) = SaveTarget::for_folder(&dir, None, None).unwrap();
        let SaveTarget::Folder { dir: d, backup_dir } = &t else { panic!() };
        assert_eq!(d, &dir);
        assert_eq!(backup_dir, &Path::new("/x/bankstander").join("osrs_backups").join(ALT));
        assert_eq!(l.sync_dir, Path::new("/x/bankstander"));
    }

    /// Final review I1: a backup set folder holds files under the game's own names, so
    /// opening it would let a Save write over that backup in place. Any folder at or under
    /// a backups folder (`osrs_backups`, however spelled, with or without a sync folder
    /// known) is refused; a folder merely named like it is not.
    #[test]
    fn a_folder_in_the_backups_is_refused() {
        let s = Path::new("/s");
        for dir in [
            "/s/osrs_backups/pc-1/2026-10-01_10-00-00Z",
            "/s/osrs_backups/pc-1",
            "/s/osrs_backups",
            "/s/OSRS_Backups/u0-1/2026-10-01_10-00-00Z_2",
            "/elsewhere/old/osrs_backups/u0-1/2026-10-01_10-00-00Z",
            "/s/osrs_backups/x/current/u0-123",
        ] {
            for sync in [Some(s), None] {
                assert_eq!(SaveTarget::for_folder(Path::new(dir), sync, None).err(), Some(NotOpened::Backup), "{dir} {sync:?}");
            }
        }
        assert!(SaveTarget::for_folder(Path::new("/s/osrs_backups_old/pc-1"), Some(s), None).is_ok(), "only that name");
        assert!(NotOpened::Backup.to_string().contains("Backups › Restore"));
    }

    #[test]
    fn other_folder_backs_up_to_sync_dir() {
        assert_eq!(SaveTarget::for_folder(Path::new("/game/users/1"), None, None).err(), Some(NotOpened::NoSyncDir), "needs the sync dir");
        assert_eq!(SaveTarget::for_folder(Path::new("/x/bankstander/current"), None, None).err(), Some(NotOpened::NoSyncDir), "needs the sync dir");
        let (t, _) = SaveTarget::for_folder(Path::new("/game/users/1"), Some(Path::new("/s")), None).unwrap();
        let SaveTarget::Folder { backup_dir, .. } = t else { panic!() };
        assert_eq!(backup_dir, Path::new("/s").join("osrs_backups").join("pc-1"));
    }

    /// SC-4: a folder opened on a PC client account folder is that account: its Save
    /// takes the account's snapshot (every game file, one set) and brings its copy in
    /// `current/pc-<id>/` and the sync record in line, as a save from its card does. A
    /// folder of that name elsewhere stays a folder.
    #[test]
    fn a_pc_client_account_folder_saves_as_that_account() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "cur");
        let dir = pc_a().base(&l).unwrap();
        let (t, tl) = SaveTarget::folder_in(&dir, l.clone());
        assert_eq!(t, SaveTarget::Game(pc_a()));
        assert_eq!(tl.sync_dir, l.sync_dir);
        let elsewhere = Path::new("/home/me/Desktop").join(&pc_a().id);
        assert!(matches!(SaveTarget::folder_in(&elsewhere, l.clone()).0, SaveTarget::Folder { .. }), "not the client's");
        let k = FileKind::EntrySwaps;
        let saved = b"1\nsaved\n".to_vec();
        let rep = save_profile(&fs, &tl, &t, &[(k, saved.clone())], &[], now(), &Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        let sets = crate::backup::list_backups(&fs, &l, &pc_a());
        assert_eq!(sets.len(), 1);
        assert_eq!(sets[0].files.len(), FileKind::ALL.len(), "the whole snapshot: {:?}", sets[0].files);
        assert_eq!(fs.get(&cur_file(&l, &pc_a(), k)).unwrap(), saved, "its copy brought in line");
        assert_eq!(recorded(&fs, &l, &pc_a(), k), Some((hex(&saved), hex(&saved))));
    }

    /// Task 1 review M3: a folder opened on the desktop (`for_folder`, as Open folder…
    /// asks) that is the PC client's own account folder, under the game folder in use,
    /// is saved as that account; a folder of that name elsewhere, or in the client's folder
    /// but not named like an account, stays a folder; without a sync folder, neither.
    #[test]
    fn opening_a_pc_client_account_folder_saves_as_that_account() {
        let local = Path::new(r"C:\Users\me\AppData\Local");
        let users = local.join("Jagex").join("Old School Runescape").join("users");
        let layout = |s: PathBuf| Layout::desktop(s, Some(users.clone()));
        let sync = Path::new(r"D:\bankstander");
        let id = "123456789";
        let (t, l) = SaveTarget::for_folder_with(&users.join(id), Some(sync), layout).unwrap();
        assert_eq!(t, SaveTarget::Game(AccountId::new(Place::Pc, id)));
        assert_eq!((l.sync_dir.as_path(), l.pc_users.as_deref()), (sync, Some(users.as_path())));
        let (t, _) = SaveTarget::for_folder_with(&local.join("Desktop").join(id), Some(sync), layout).unwrap();
        assert!(matches!(t, SaveTarget::Folder { .. }), "not the client's: {t:?}");
        let (t, _) = SaveTarget::for_folder_with(&users.join("notes"), Some(sync), layout).unwrap();
        assert!(matches!(t, SaveTarget::Folder { .. }), "not an account: {t:?}");
        assert_eq!(SaveTarget::for_folder_with(&users.join(id), None, layout).err(), Some(NotOpened::NoSyncDir), "needs the sync dir");
        // `for_folder` uses the game folder it is given.
        let (t, _) = SaveTarget::for_folder(&users.join(id), Some(sync), Some(&users)).unwrap();
        assert_eq!(t, SaveTarget::Game(AccountId::new(Place::Pc, id)));
        let (t, _) = SaveTarget::for_folder(&users.join(id), Some(sync), None).unwrap();
        assert!(matches!(t, SaveTarget::Folder { .. }), "no game folder known: {t:?}");
    }

    /// The `src_tag` copy of `from`'s preferences2.dat as pushed over `to`'s `target_tag` one.
    pub(crate) fn moved(src_tag: &str, from: &AccountId, target_tag: &str, to: &AccountId) -> Vec<u8> {
        let target = bytes(target_tag, to, FileKind::Preferences2);
        with_name_of(&bytes(src_tag, from, FileKind::Preferences2), Some(&target), &crate::Versions::default()).unwrap()
    }

    pub(crate) fn name_of(b: &[u8]) -> Option<String> {
        osrs_formats::Prefs::read_str(b, crate::accounts::NAME_KEY)
    }

    #[test]
    fn push_to_other_account_keeps_target_name() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "cur");
        let rep = push(&fs, &l, &PushSource::From(b()), &[a()], Kind::ALL, now(), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        let got = fs.get(&game_file(&l, &a(), FileKind::Preferences2)).unwrap();
        assert_eq!(name_of(&got), Some(format!("game:{}", a().key())));
        // Everything but the name is the source's, and the old file is backed up first.
        let (mut x, mut y) = (osrs_formats::Prefs::parse(&got).unwrap(), osrs_formats::Prefs::parse(&bytes("cur", &b(), FileKind::Preferences2)).unwrap());
        x.remove(crate::accounts::NAME_KEY);
        y.remove(crate::accounts::NAME_KEY);
        assert_eq!(x, y);
        // The test preferences2.dat files differ only by the name, which is kept: that
        // file is unchanged and not written, but the snapshot holds all three.
        assert_eq!(count_under(&fs, &backups(&a())), 3);
        // The PC keeps its own name too.
        let rep = push_pc(&fs, &l, &PushSource::From(a()), &[pc_a()], Kind::ALL, now(), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        assert_eq!(name_of(&fs.get(&game_file(&l, &pc_a(), FileKind::Preferences2)).unwrap()), Some(format!("game:{}", pc_a().key())));
    }

    /// A game file whose `stat` fails (su refused for that one call) is not missing: Push
    /// neither creates it fresh nor writes over it without a backup. The account's
    /// snapshot can't be whole, so none of its files is written.
    #[test]
    fn push_never_treats_a_failed_stat_as_missing() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "cur");
        let dst = game_file(&l, &a(), FileKind::EntrySwaps);
        fs.fail_reads_under(&dst);
        let rep = push(&fs, &l, &PushSource::Each, &[a()], Kind::ALL, now(), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 1, "{:#?}", rep.lines);
        assert_eq!(fs.get(&dst).unwrap(), bytes("game", &a(), FileKind::EntrySwaps), "not overwritten");
        assert!(!rep.lines.iter().any(|x| matches!(x.subject, Some(Subject::Created { .. }))), "{:#?}", rep.lines);
        assert!(fail_texts(&rep)[0].starts_with("Could not back up the game files of"), "{:#?}", rep.lines);
        for k in FileKind::ALL {
            assert_eq!(fs.get(&game_file(&l, &a(), k)).unwrap(), bytes("game", &a(), k), "{k:?} not written either");
        }
        assert_eq!(count_under(&fs, &backups(&a())), 0, "no partial snapshot");
    }

    /// A source whose `stat` fails is a failed read, not a missing or skipped file.
    #[test]
    fn a_failed_stat_of_a_source_is_a_failed_read() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "cur");
        let src = game_file(&l, &a(), FileKind::EntrySwaps);
        fs.fail_reads_under(&src);
        let rep = pull_all(&fs, &l, now()).unwrap();
        assert_eq!(rep.failures, 1, "{:#?}", rep.lines);
        let bad: Vec<&str> = rep.lines.iter().filter(|x| !x.ok).map(|x| x.text.as_str()).collect();
        assert!(bad[0].starts_with("Could not read ") && bad[0].contains("entryswaps.dat"), "{bad:?}");
        assert_eq!(fs.get(&cur_file(&l, &a(), FileKind::EntrySwaps)).unwrap(), bytes("cur", &a(), FileKind::EntrySwaps));
        // Push to a game file the account lacks, from a copy whose stat fails: a
        // failure, not a skip, and nothing created.
        let d = AccountId::new(Place::U10, "42");
        fs.put(&game_file(&l, &d, FileKind::Preferences2), b"p");
        fs.put(&cur_file(&l, &d, FileKind::EntrySwaps), b"swaps");
        fs.fail_reads_under(&cur_file(&l, &d, FileKind::EntrySwaps));
        let rep = push(&fs, &l, &PushSource::Each, std::slice::from_ref(&d), Kind::ALL, now(), &crate::Versions::default()).unwrap();
        assert!(fs.get(&game_file(&l, &d, FileKind::EntrySwaps)).is_none(), "nothing created");
        let bad: Vec<&str> = rep.lines.iter().filter(|x| !x.ok).map(|x| x.text.as_str()).collect();
        assert!(bad.iter().any(|t| t.contains("nothing copied") && t.contains("could not be read") && t.contains("entryswaps.dat")), "{:#?}", rep.lines);
        let skipped = |r: &ReportLine| matches!(&r.subject, Some(Subject::Skipped { name, .. }) if name == "entryswaps.dat");
        assert!(!rep.lines.iter().any(skipped), "{:#?}", rep.lines);
    }

    /// Every log line, from any test, once [`capture_logs`] has run.
    pub(crate) static LOGGED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

    pub(crate) struct Capture;

    impl log::Log for Capture {
        fn enabled(&self, _: &log::Metadata) -> bool {
            true
        }
        fn log(&self, r: &log::Record) {
            LOGGED.lock().unwrap().push(r.args().to_string());
        }
        fn flush(&self) {}
    }

    pub(crate) fn capture_logs() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            log::set_logger(&Capture).unwrap();
            log::set_max_level(log::LevelFilter::Trace);
        });
    }

    pub(crate) fn fail_texts(rep: &Report) -> Vec<String> {
        rep.lines.iter().filter(|x| !x.ok).map(|x| x.text.clone()).collect()
    }

    /// T1: a failed write, backup or read says why, and every failure is logged.
    #[test]
    fn failures_say_why_and_are_logged() {
        capture_logs();
        let (fs, l) = seeded();
        seed_current(&fs, &l, "cur");
        fs.fail_writes_under(&norm(&a().base(&l).unwrap()));
        fs.fail_writes_under(backups(&c()).trim_end_matches('/'));
        fs.fail_reads_under(&cur_file(&l, &b(), FileKind::EntrySwaps));
        let rep = push(&fs, &l, &PushSource::Each, &[a(), b(), c()], Kind::ALL, now(), &crate::Versions::default()).unwrap();
        let bad = fail_texts(&rep);
        let has = |start: &str, why: &str| bad.iter().any(|t| t.starts_with(start) && t.contains(why));
        assert!(has("Could not copy entryswaps.dat", ": MemFs: writes blocked"), "{bad:#?}");
        assert!(has("Could not back up", ": MemFs: writes blocked"), "{bad:#?}");
        assert!(has(&format!("{}: nothing copied: the copy", b().key()), "could not be read: MemFs: stat blocked"), "{bad:#?}");
        let logged = LOGGED.lock().unwrap().clone();
        for t in &bad {
            assert!(logged.contains(&crate::report::log_safe(t)), "not logged: {t}");
        }
    }

    /// `a`'s `tag` preferences2.dat without its last 3 bytes: a file cut short.
    pub(crate) fn short_prefs(tag: &str, a: &AccountId) -> Vec<u8> {
        let p = bytes(tag, a, FileKind::Preferences2);
        p[..p.len() - 3].to_vec()
    }

    pub(crate) fn game_and_backups(fs: &MemFs, l: &Layout, a: &AccountId) -> Vec<(String, Option<Vec<u8>>)> {
        let game = norm(&a.base(l).unwrap());
        snapshot(fs).into_iter().filter(|(p, _)| p.starts_with(&format!("{game}/")) || (p.starts_with(&backups(a)) && !is_mark(p))).collect()
    }

    /// C5: Push refuses a copy that is empty or a preferences file cut short. The file is
    /// named, nothing is written for that account (or any account it is the source of),
    /// and the others go on. A version the parser doesn't know still moves.
    #[test]
    fn push_refuses_a_damaged_copy() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "cur");
        fs.put(&cur_file(&l, &a(), FileKind::EntrySwapsAlt), b"");
        fs.put(&cur_file(&l, &c(), FileKind::Preferences2), &short_prefs("cur", &c()));
        let (before_a, before_c) = (game_and_backups(&fs, &l, &a()), game_and_backups(&fs, &l, &c()));
        let rep = push(&fs, &l, &PushSource::Each, &[a(), b(), c()], Kind::ALL, now(), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 2, "{:#?}", rep.lines);
        let bad = fail_texts(&rep);
        let names = |t: &String, x: &AccountId, k: FileKind| t.contains(&x.key()) && t.contains(&shown(&l.current_path(x, k)));
        assert!(bad.iter().any(|t| names(t, &a(), FileKind::EntrySwapsAlt) && t.contains("empty")), "{bad:#?}");
        assert!(bad.iter().any(|t| names(t, &c(), FileKind::Preferences2)), "{bad:#?}");
        assert_eq!(game_and_backups(&fs, &l, &a()), before_a, "nothing written for a, not even its good files");
        assert_eq!(game_and_backups(&fs, &l, &c()), before_c);
        for k in FileKind::ALL {
            assert_eq!(fs.get(&game_file(&l, &b(), k)).unwrap(), bytes("cur", &b(), k));
        }
        // a's copy is the source of b's push: refused for b too.
        let before_b = game_and_backups(&fs, &l, &b());
        let rep = push(&fs, &l, &PushSource::From(a()), &[b()], Kind::ALL, now(), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 1, "{:#?}", rep.lines);
        assert_eq!(game_and_backups(&fs, &l, &b()), before_b);
        // A swap file with no swaps is valid.
        fs.put(&cur_file(&l, &a(), FileKind::EntrySwapsAlt), b"1\n");
        let rep = push(&fs, &l, &PushSource::Each, &[a()], Kind::ALL, now(), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        assert_eq!(fs.get(&game_file(&l, &a(), FileKind::EntrySwapsAlt)).unwrap(), b"1\n");
    }

    /// T5: a target folder that is gone is named with what to do, not as a bare path.
    #[test]
    fn a_game_folder_gone_says_to_log_in_once() {
        let (fs, l) = seeded();
        fs.remove_dir_all(&a().base(&l).unwrap()).unwrap();
        let rep = save_profile(&fs, &l, &SaveTarget::Game(a()), &[(FileKind::EntrySwaps, b"1\nx\n".to_vec())], &[], now(), &crate::Versions::default()).unwrap();
        let dir = shown(&a().base(&l).unwrap());
        assert_eq!(fail_texts(&rep), [format!("{}: entryswaps.dat not written: its folder {dir} is gone from the game; log in with it once first", a().key())]);
        // A folder that isn't an account's says only what happened.
        let other = "/elsewhere/gone";
        let rep = save_profile(&fs, &l, &SaveTarget::Folder { dir: other.into(), backup_dir: "/elsewhere/bk".into() }, &[(FileKind::EntrySwaps, b"1\nx\n".to_vec())], &[], now(), &crate::Versions::default()).unwrap();
        assert_eq!(fail_texts(&rep), [format!("entryswaps.dat not written: the folder {} is gone", shown(Path::new(other)))]);
    }

    /// A game file that is listed but gone by the time it is read is named so, and its
    /// copy is left as it was.
    #[test]
    fn pull_names_a_game_file_that_went_away_while_read() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "old");
        let src = a().base(&l).unwrap().join("entryswaps.dat");
        fs.vanish_on_read(&src.to_string_lossy());
        let rep = pull_all(&fs, &l, now()).unwrap();
        assert_eq!(
            fail_texts(&rep),
            [format!("{}: entryswaps.dat not copied: the game file {} went away while it was read", a().key(), shown(&src))]
        );
        assert_eq!(fs.get(&cur_file(&l, &a(), FileKind::EntrySwaps)).unwrap(), bytes("old", &a(), FileKind::EntrySwaps));
    }

    /// A game file with no copy to push over it: the account's other files still go, and
    /// the line says to pull first.
    #[test]
    fn push_names_a_missing_copy_and_says_to_pull_first() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "cur");
        let copy = l.current_path(&a(), FileKind::EntrySwapsAlt);
        fs.remove(&copy.to_string_lossy());
        let before = fs.get(&game_file(&l, &a(), FileKind::EntrySwapsAlt));
        let rep = push(&fs, &l, &PushSource::Each, &[a()], Kind::ALL, now(), &crate::Versions::default()).unwrap();
        assert_eq!(
            fail_texts(&rep),
            [format!(
                "{}: entryswapsalt.dat not copied: there is no copy {} to copy from, so the game's own is kept",
                a().key(),
                shown(&copy)
            )]
        );
        assert_eq!(fs.get(&game_file(&l, &a(), FileKind::EntrySwapsAlt)), before, "left as it was");
        assert_eq!(fs.get(&game_file(&l, &a(), FileKind::EntrySwaps)).unwrap(), bytes("cur", &a(), FileKind::EntrySwaps));
    }

    /// A copy that can't be read stops its account's push like a damaged one: none of
    /// that account's files is written, the line names the file and why, and the other
    /// accounts still push.
    #[test]
    fn push_refuses_an_account_whose_copy_cannot_be_read() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "cur");
        fs.fail_reads_under(&cur_file(&l, &a(), FileKind::EntrySwapsAlt));
        let before = game_and_backups(&fs, &l, &a());
        let rep = push(&fs, &l, &PushSource::Each, &[a(), b()], Kind::ALL, now(), &crate::Versions::default()).unwrap();
        assert_eq!(fail_texts(&rep), [format!("{}: nothing copied: the copy {} could not be read: MemFs: stat blocked", a().key(), shown(&l.current_path(&a(), FileKind::EntrySwapsAlt)))]);
        assert_eq!(game_and_backups(&fs, &l, &a()), before, "nothing written for a, not even its readable files");
        for k in FileKind::ALL {
            assert_eq!(fs.get(&game_file(&l, &b(), k)).unwrap(), bytes("cur", &b(), k), "b still pushes");
        }
    }

    /// C5: Pull still runs with the game open, but a game file that is empty or a
    /// preferences file cut short (the game may be writing it) is not copied.
    #[test]
    fn pull_leaves_a_game_file_that_looks_mid_write() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "old");
        fs.set_running(true);
        fs.put(&game_file(&l, &a(), FileKind::Preferences2), &short_prefs("game", &a()));
        fs.put(&game_file(&l, &a(), FileKind::EntrySwaps), b"");
        let rep = pull_all(&fs, &l, now()).unwrap();
        assert_eq!(rep.failures, 2, "{:#?}", rep.lines);
        for t in fail_texts(&rep) {
            assert!(t.contains(&a().key()) && t.contains("looked mid-write") && t.contains("after closing the game"), "{t}");
        }
        assert_eq!(fs.get(&cur_file(&l, &a(), FileKind::Preferences2)).unwrap(), bytes("old", &a(), FileKind::Preferences2));
        assert_eq!(fs.get(&cur_file(&l, &a(), FileKind::EntrySwaps)).unwrap(), bytes("old", &a(), FileKind::EntrySwaps));
        assert_eq!(fs.get(&cur_file(&l, &a(), FileKind::EntrySwapsAlt)).unwrap(), bytes("game", &a(), FileKind::EntrySwapsAlt));
        assert_eq!(fs.get(&cur_file(&l, &b(), FileKind::Preferences2)).unwrap(), bytes("game", &b(), FileKind::Preferences2));
    }

    /// A swap file with CRLF line endings (hand-edited on Windows) reads fine in the
    /// editor, so it isn't damaged: a pull takes it. Cut short, or with a BOM (which the
    /// parser refuses too), it is.
    #[test]
    fn crlf_swap_file_is_not_damaged() {
        for kind in [FileKind::EntrySwaps, FileKind::EntrySwapsAlt] {
            assert_eq!(looks_damaged(kind, b"1\r\nA,x\r\nB,y\r\n"), None);
            assert_eq!(looks_damaged(kind, b"1\r\n"), None);
            assert!(looks_damaged(kind, b"1\r\nA,x").is_some(), "cut short");
            assert!(looks_damaged(kind, b"\xef\xbb\xbf1\nA,x\n").is_some(), "a BOM");
            assert!(looks_damaged(kind, b"1 \r\nA,x\r\n").is_some());
        }
        let (fs, l) = seeded();
        seed_current(&fs, &l, "old");
        fs.put(&game_file(&l, &a(), FileKind::EntrySwaps), b"1\r\nA,x\r\n");
        let rep = pull_all(&fs, &l, now()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        assert_eq!(fs.get(&cur_file(&l, &a(), FileKind::EntrySwaps)).unwrap(), b"1\r\nA,x\r\n");
    }

    /// A swap file whose first line is another number is another version, not damage: a
    /// pull takes it as it is (the editor decides whether it can edit it). Cut short, or a
    /// first line that is no number, it is damaged.
    #[test]
    fn a_swap_file_of_another_version_is_not_damaged() {
        for kind in [FileKind::EntrySwaps, FileKind::EntrySwapsAlt] {
            assert_eq!(looks_damaged(kind, b"2\nA,x\n"), None);
            assert_eq!(looks_damaged(kind, b"10\r\nA,x\r\n"), None);
            assert!(looks_damaged(kind, b"2\nA,x").is_some(), "cut short");
            assert!(looks_damaged(kind, b"v2\nA,x\n").is_some());
            assert!(looks_damaged(kind, b"\nA,x\n").is_some());
        }
        let (fs, l) = seeded();
        seed_current(&fs, &l, "old");
        fs.put(&game_file(&l, &a(), FileKind::EntrySwaps), b"2\nA,x\n");
        let rep = pull_all(&fs, &l, now()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        assert_eq!(fs.get(&cur_file(&l, &a(), FileKind::EntrySwaps)).unwrap(), b"2\nA,x\n");
    }

    /// With the game closed, a damaged game file can't be mid-write: the line says it is
    /// damaged, and how, without asking to close the game. Bytes after the end of a
    /// preferences file are "not in the known format", not "cut short".
    #[test]
    fn pull_with_the_game_closed_calls_a_bad_game_file_damaged() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "old");
        fs.put(&game_file(&l, &a(), FileKind::Preferences2), &short_prefs("game", &a()));
        let mut long = bytes("game", &b(), FileKind::Preferences2);
        long.extend_from_slice(b"xyz");
        fs.put(&game_file(&l, &b(), FileKind::Preferences2), &long);
        let rep = pull_all(&fs, &l, now()).unwrap();
        let bad = fail_texts(&rep);
        assert_eq!(bad.len(), 2, "{bad:#?}");
        for t in &bad {
            assert!(t.contains("the game file is damaged") && t.contains("Your copy is kept") && !t.contains("closing the game"), "{t}");
        }
        let of = |x: &AccountId| bad.iter().find(|t| t.starts_with(&format!("{}:", x.key()))).unwrap();
        assert!(of(&a()).contains("it is cut short: "), "{}", of(&a()));
        assert!(of(&b()).contains("it is not in the known format: ") && of(&b()).contains("3 bytes after the end"), "{}", of(&b()));
        assert_eq!(fs.get(&cur_file(&l, &b(), FileKind::Preferences2)).unwrap(), bytes("old", &b(), FileKind::Preferences2));
    }

    /// An `Fs` whose first read of `path` fails (not as "not found"), as a refused `su` can.
    pub(crate) struct FlakyRead {
        fs: MemFs,
        path: String,
        failed: std::sync::atomic::AtomicBool,
    }

    impl Fs for FlakyRead {
        fn read(&self, p: &Path) -> io::Result<Vec<u8>> {
            if norm(p) == self.path && !self.failed.swap(true, std::sync::atomic::Ordering::Relaxed) {
                return Err(io::Error::other("su: transient failure"));
            }
            self.fs.read(p)
        }
        fn write(&self, p: &Path, d: &[u8]) -> io::Result<()> { self.fs.write(p, d) }
        fn info(&self, p: &Path) -> io::Result<Option<crate::FileInfo>> { self.fs.info(p) }
        fn is_dir(&self, p: &Path) -> io::Result<bool> { self.fs.is_dir(p) }
        fn create_dir_all(&self, p: &Path) -> io::Result<()> { self.fs.create_dir_all(p) }
        fn fix_app_perms(&self, p: &Path) -> io::Result<Option<String>> { self.fs.fix_app_perms(p) }
        fn game_running(&self) -> io::Result<bool> { self.fs.game_running() }
        fn stop_game(&self) -> io::Result<()> { self.fs.stop_game() }
        fn list_dir(&self, p: &Path) -> io::Result<Vec<String>> { self.fs.list_dir(p) }
        fn remove_dir_all(&self, p: &Path) -> io::Result<()> { self.fs.remove_dir_all(p) }
        fn create_dir(&self, p: &Path) -> io::Result<()> { self.fs.create_dir(p) }
        fn rename_dir(&self, from: &Path, to: &Path, origin: Option<&str>) -> io::Result<()> { self.fs.rename_dir(from, to, origin) }
        fn remove_empty_dirs(&self, paths: &[PathBuf]) -> Vec<io::Result<()>> { self.fs.remove_empty_dirs(paths) }
    }

    /// C7: a cross-account push that can't read the target's preferences2.dat (for its
    /// name) fails that account; it never writes it with the name blanked.
    #[test]
    fn push_never_blanks_a_name_it_could_not_read() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "cur");
        let dst = game_file(&l, &a(), FileKind::Preferences2);
        let fs = FlakyRead { fs, path: dst.clone(), failed: Default::default() };
        let rep = push(&fs, &l, &PushSource::From(b()), &[a()], Kind::ALL, now(), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 1, "{:#?}", rep.lines);
        assert!(fail_texts(&rep)[0].contains("transient failure"), "{:#?}", rep.lines);
        assert_eq!(fs.fs.get(&dst).unwrap(), bytes("game", &a(), FileKind::Preferences2), "not written");
        assert_eq!(fs.fs.get(&game_file(&l, &a(), FileKind::EntrySwaps)).unwrap(), bytes("game", &a(), FileKind::EntrySwaps), "the whole account waits");
    }

    /// Q5: a swap copy that is empty or whose header is no version number is refused for
    /// its account: nothing is written and the line names the file. (One without a final
    /// newline is whole: see `a_copy_without_a_final_newline_is_pushed`.)
    #[test]
    fn push_refuses_a_cut_short_swap_copy() {
        for bad in [&b"v2\nBank,Withdraw-1\n"[..], b""] {
            let (fs, l) = seeded();
            seed_current(&fs, &l, "cur");
            fs.put(&cur_file(&l, &a(), FileKind::EntrySwaps), bad);
            let before = game_and_backups(&fs, &l, &a());
            let rep = push(&fs, &l, &PushSource::Each, &[a()], Kind::ALL, now(), &crate::Versions::default()).unwrap();
            assert_eq!(rep.failures, 1, "{:#?}", rep.lines);
            let t = &fail_texts(&rep)[0];
            assert!(t.contains(&a().key()) && t.contains(&shown(&l.current_path(&a(), FileKind::EntrySwaps))) && t.contains("looks damaged"), "{t}");
            assert_eq!(game_and_backups(&fs, &l, &a()), before);
        }
    }

    /// Q5: Pull doesn't copy a game swap file that is cut short; the game may be writing it.
    #[test]
    fn pull_skips_a_cut_short_game_swap_file() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "old");
        fs.set_running(true);
        fs.put(&game_file(&l, &a(), FileKind::EntrySwaps), b"1\nBank,Withdraw-1");
        let rep = pull_all(&fs, &l, now()).unwrap();
        assert_eq!(rep.failures, 1, "{:#?}", rep.lines);
        let t = &fail_texts(&rep)[0];
        assert!(t.contains(&a().key()) && t.contains("looked mid-write") && t.contains("after closing the game"), "{t}");
        assert_eq!(fs.get(&cur_file(&l, &a(), FileKind::EntrySwaps)).unwrap(), bytes("old", &a(), FileKind::EntrySwaps));
    }

    /// Q4: a source preferences2.dat that can't be parsed stops the whole target before
    /// any write, swap files included (here: an unknown file version that doesn't read
    /// cleanly with the known layout).
    #[test]
    fn push_from_other_account_is_all_or_nothing_on_unknown_prefs() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "cur");
        // An unknown version is not damage (it moves as is), but it has no name to keep.
        let mut p = bytes("cur", &b(), FileKind::Preferences2);
        p[0] = 6;
        p.extend_from_slice(&[0, 1]);
        fs.put(&cur_file(&l, &b(), FileKind::Preferences2), &p);
        let before = game_and_backups(&fs, &l, &a());
        let rep = push(&fs, &l, &PushSource::From(b()), &[a()], Kind::ALL, now(), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 1, "{:#?}", rep.lines);
        assert!(fail_texts(&rep)[0].contains("nothing copied") && fail_texts(&rep)[0].contains(&a().key()));
        assert_eq!(game_and_backups(&fs, &l, &a()), before, "neither swap file is written");
    }

    /// `x` with its version byte (or line) made `v`.
    fn in_version(k: FileKind, x: &[u8], v: &str) -> Vec<u8> {
        match k {
            FileKind::Preferences2 => [&[v.parse::<u8>().unwrap()][..], &x[1..]].concat(),
            _ => [v.as_bytes(), &x[x.iter().position(|&c| c == b'\n').unwrap()..]].concat(),
        }
    }

    fn accepting(pairs: &[(crate::Format, &str)]) -> crate::Versions {
        let mut v = crate::Versions::default();
        pairs.iter().for_each(|(f, x)| v.insert(*f, x));
        v
    }

    /// A copy from an account whose preferences2.dat is in a version bankstander doesn't
    /// know: refused, with nothing written, until that version is accepted; then it goes
    /// only where the game's file is that version too (it never changes a file's version),
    /// or where there is none.
    #[test]
    fn copy_from_an_unknown_version_needs_it_accepted_and_one_version() {
        let k = FileKind::Preferences2;
        let (fs, l) = seeded();
        seed_current(&fs, &l, "cur");
        let p6 = in_version(k, &bytes("cur", &b(), k), "6");
        fs.put(&cur_file(&l, &b(), k), &p6);
        // Not accepted: nothing of a's is written.
        let before = game_and_backups(&fs, &l, &a());
        let rep = push(&fs, &l, &PushSource::From(b()), &[a()], Kind::ALL, now(), &crate::Versions::default()).unwrap();
        assert_eq!(fail_texts(&rep), [format!("{}: nothing copied: the copy {} is version 6, not accepted for editing yet", a().key(), shown(&l.current_path(&b(), k)))]);
        assert_eq!(game_and_backups(&fs, &l, &a()), before);
        // Accepted, a's file version 5: preferences2.dat stays as it is; the rest goes.
        let six = accepting(&[(crate::Format::Prefs, "6")]);
        let rep = push(&fs, &l, &PushSource::From(b()), &[a()], Kind::ALL, now(), &six).unwrap();
        assert_eq!(fail_texts(&rep), [format!("{}: preferences2.dat not copied: the game's is version 5; the copy is version 6", a().key())]);
        assert_eq!(fs.get(&game_file(&l, &a(), k)).unwrap(), bytes("game", &a(), k));
        assert_eq!(fs.get(&game_file(&l, &a(), FileKind::EntrySwaps)).unwrap(), bytes("cur", &b(), FileKind::EntrySwaps));
        // a's file version 6 too: it goes, with a's name, as version 6.
        let a6 = in_version(k, &bytes("game", &a(), k), "6");
        fs.put(&game_file(&l, &a(), k), &a6);
        let rep = push(&fs, &l, &PushSource::From(b()), &[a()], Kind::ALL, now() + chrono::Duration::minutes(1), &six).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        let got = fs.get(&game_file(&l, &a(), k)).unwrap();
        assert_eq!(got, with_name_of(&p6, Some(&a6), &six).unwrap());
        assert_eq!(got[0], 6);
        // No file there: made from the copy, as version 6.
        fs.remove(&game_file(&l, &c(), k));
        let rep = push(&fs, &l, &PushSource::From(b()), &[c()], Kind::ALL, now() + chrono::Duration::minutes(2), &six).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        assert_eq!(fs.get(&game_file(&l, &c(), k)).unwrap()[0], 6);
    }

    /// A copy into an account whose game file is in a version bankstander doesn't know
    /// leaves that file as it is: until the version is accepted, and after it when the
    /// copy is another version. The account's other files are copied.
    #[test]
    fn copy_into_an_unknown_version_leaves_that_file() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "cur");
        for (k, v, f) in [(FileKind::Preferences2, "6", crate::Format::Prefs), (FileKind::EntrySwaps, "2", crate::Format::Swaps)] {
            let theirs = in_version(k, &bytes("game", &a(), k), v);
            fs.put(&game_file(&l, &a(), k), &theirs);
            let rep = push(&fs, &l, &PushSource::From(b()), &[a()], Kind::ALL, now(), &crate::Versions::default()).unwrap();
            let line = format!("{}: {} not copied: the game's is version {v}, not accepted for editing yet", a().key(), k.file_name());
            assert_eq!(fail_texts(&rep), [line], "{k:?}");
            assert_eq!(fs.get(&game_file(&l, &a(), k)).unwrap(), theirs, "{k:?}");
            let rep = push(&fs, &l, &PushSource::From(b()), &[a()], Kind::ALL, now() + chrono::Duration::minutes(1), &accepting(&[(f, v)])).unwrap();
            let known = f.known();
            assert_eq!(fail_texts(&rep), [format!("{}: {} not copied: the game's is version {v}; the copy is version {known}", a().key(), k.file_name())]);
            assert_eq!(fs.get(&game_file(&l, &a(), k)).unwrap(), theirs, "{k:?}: never another version");
            fs.put(&game_file(&l, &a(), k), &bytes("game", &a(), k));
        }
        // Pushed to itself the same: an account's own older copy never goes back over
        // the game's newer version.
        let theirs = in_version(FileKind::EntrySwaps, &bytes("game", &a(), FileKind::EntrySwaps), "2");
        fs.put(&game_file(&l, &a(), FileKind::EntrySwaps), &theirs);
        let rep = push(&fs, &l, &PushSource::Each, &[a()], Kind::ALL, now() + chrono::Duration::minutes(2), &accepting(&[(crate::Format::Swaps, "2")])).unwrap();
        assert_eq!(fail_texts(&rep), [format!("{}: entryswaps.dat not copied: the game's is version 2; the copy is version 1", a().key())]);
        assert_eq!(fs.get(&game_file(&l, &a(), FileKind::EntrySwaps)).unwrap(), theirs);
    }

    #[test]
    fn push_each_to_itself_unchanged() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "cur");
        let rep = push(&fs, &l, &PushSource::Each, &[a(), b(), c()], Kind::ALL, now(), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        for t in [a(), b(), c()] {
            assert_eq!(fs.get(&game_file(&l, &t, FileKind::Preferences2)).unwrap(), bytes("cur", &t, FileKind::Preferences2));
        }
        // From(itself) is the same.
        push(&fs, &l, &PushSource::From(a()), &[a()], Kind::ALL, now(), &crate::Versions::default()).unwrap();
        assert_eq!(fs.get(&game_file(&l, &a(), FileKind::Preferences2)).unwrap(), bytes("cur", &a(), FileKind::Preferences2));
    }

    #[test]
    fn unparseable_source_prefs_fails_the_whole_account() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "cur");
        fs.put(&cur_file(&l, &b(), FileKind::Preferences2), b"\x09garbage");
        let before = snapshot(&fs);
        let rep = push(&fs, &l, &PushSource::From(b()), &[a()], Kind::ALL, now(), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 1, "{:#?}", rep.lines);
        assert!(rep.lines.iter().any(|x| !x.ok && x.text.contains("preferences2.dat")));
        assert_eq!(before, snapshot(&fs), "nothing written or backed up");
    }

    /// The files under `prefix`, but for sets' completion and origin marks.
    pub(crate) fn count_under(fs: &MemFs, prefix: &str) -> usize {
        fs.paths().iter().filter(|p| p.starts_with(prefix) && !is_mark(p)).count()
    }

    /// Whether `p` is a backup set's completion mark (`fs::SET_COMPLETE`) or origin marker
    /// (`fs::ORIGIN_PREFIX`).
    pub(crate) fn is_mark(p: &str) -> bool {
        p.ends_with(&format!("/{}", crate::fs::SET_COMPLETE)) || p.rsplit('/').next().is_some_and(|n| n.starts_with(crate::fs::ORIGIN_PREFIX))
    }

    pub(crate) fn snapshot(fs: &MemFs) -> Vec<(String, Option<Vec<u8>>)> {
        fs.paths().into_iter().map(|p| { let d = fs.get(&p); (p, d) }).collect()
    }

    pub(crate) fn backups(a: &AccountId) -> String {
        format!("{}/", norm(&layout().backup_dir_for(a)))
    }

    /// Rebuilds `fs` without the file `missing` (MemFs has no delete).
    pub(crate) fn without(fs: &MemFs, missing: &str) -> MemFs {
        let fs2 = MemFs::new();
        for (p, d) in snapshot(fs) {
            if p != missing {
                fs2.put(&p, &d.unwrap());
            }
        }
        fs2
    }

    #[test]
    fn pull_copies_every_account() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "old");
        let rep = pull_all(&fs, &l, now()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        for acct in [a(), b(), c()] {
            for k in FileKind::ALL {
                assert_eq!(fs.get(&cur_file(&l, &acct, k)).unwrap(), bytes("game", &acct, k));
            }
            assert_eq!(count_under(&fs, &backups(&acct)), 0, "the old copies are not backed up");
        }
        // The PC is pulled on its own.
        assert_eq!(fs.get(&cur_file(&l, &pc_a(), FileKind::EntrySwaps)).unwrap(), bytes("old", &pc_a(), FileKind::EntrySwaps));
        let dst = l.current_path(&b(), FileKind::EntrySwaps);
        assert!(rep.lines.iter().any(|x| x.text == format!("{0}: entryswaps.dat -> current/{0}/", b().key())
            && x.subject
                == Some(Subject::Copied {
                    from: End::Game { account: b(), name: RelName::of(FileKind::EntrySwaps) },
                    to: End::Copy { account: b(), path: dst.clone() },
                })));
        assert!(!rep.lines.iter().any(|x| matches!(x.subject, Some(Subject::Backup(_) | Subject::BackupThere(_)))), "no backup lines");
    }

    #[test]
    fn pull_account_copies_only_that_account() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "old");
        let rep = pull_account(&fs, &l, &a(), now()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        for k in FileKind::ALL {
            assert_eq!(fs.get(&cur_file(&l, &a(), k)).unwrap(), bytes("game", &a(), k));
            assert_eq!(fs.get(&cur_file(&l, &b(), k)).unwrap(), bytes("old", &b(), k), "{k:?}: b untouched");
        }
        assert_eq!(count_under(&fs, &backups(&a())), 0, "the previous copy is not backed up");
        assert_eq!(count_under(&fs, &backups(&b())), 0);
        // Without a previous copy: files only, no backups.
        let (fs, l) = seeded();
        assert_eq!(pull_account(&fs, &l, &a(), now()).unwrap().failures, 0);
        assert!(fs.get(&cur_file(&l, &a(), FileKind::EntrySwaps)).is_some());
        assert!(fs.get(&cur_file(&l, &b(), FileKind::EntrySwaps)).is_none());
        assert_eq!(count_under(&fs, &backups(&a())), 0);
    }

    #[test]
    fn pull_account_refuses_unknown_and_removed() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "old");
        crate::removed::write(&fs, &l, &std::collections::BTreeSet::from([b()])).unwrap();
        let before = snapshot(&fs);
        let nobody = AccountId::new(Place::U0, "999");
        assert_eq!(pull_account(&fs, &l, &b(), now()), Err(Refused::UnknownAccount(b().key())));
        assert_eq!(pull_account(&fs, &l, &nobody, now()), Err(Refused::UnknownAccount(nobody.key())));
        assert_eq!(before, snapshot(&fs));
    }

    /// Game files whose newest set already holds all of them get no new set, and the
    /// lines say those backups were already there rather than naming them as just made.
    #[test]
    fn push_names_a_backup_already_there() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "old");
        for k in FileKind::ALL {
            let stem = k.file_name().trim_end_matches(".dat");
            fs.put(&format!("{}2026-12-01_12-00-00Z/{stem}.dat", backups(&a())), &bytes("game", &a(), k));
        }
        // As this version makes a set: it records the game's Highlights as none.
        fs.mkdir(&format!("{}2026-12-01_12-00-00Z/Highlights", backups(&a())));
        fs.put(&format!("{}2026-12-01_12-00-00Z/{}", backups(&a()), crate::fs::SET_COMPLETE), b"");
        let rep = push(&fs, &l, &PushSource::Each, &[a()], Kind::ALL, now(), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        let there = l.backup_dir_for(&a()).join("2026-12-01_12-00-00Z/entryswaps.dat");
        let line = rep.lines.iter().find(|x| x.subject == Some(Subject::BackupThere(there.clone()))).expect("named");
        assert!(line.text.starts_with("Backup already there: "), "{}", line.text);
        assert!(!fs.paths().iter().any(|p| p.contains("_20261203_100000Z") && p.contains(&a().key())), "no new backup");
        assert!(!rep.lines.iter().any(|x| matches!(x.subject, Some(Subject::Backup(_)))), "{:#?}", rep.lines);
    }

    /// C9: a Pull or Push that would write a file's own bytes over it writes nothing and
    /// backs nothing up; it says "Unchanged".
    #[test]
    fn repeated_pull_and_push_add_no_backups() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "old");
        assert_eq!(pull_all(&fs, &l, now()).unwrap().failures, 0);
        let after_first = snapshot(&fs);
        let later = now() + chrono::Duration::minutes(5);
        let rep = pull_all(&fs, &l, later).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        assert_eq!(snapshot(&fs), after_first, "nothing written, nothing backed up");
        let unchanged = format!("Unchanged: entryswaps.dat in current/{}/", a().key());
        assert!(rep.lines.iter().any(|x| x.ok && x.text == unchanged), "{:#?}", rep.lines);
        // The copies are the game's: pushing them back writes nothing either.
        let rep = push(&fs, &l, &PushSource::Each, &[a(), b(), c()], Kind::ALL, later, &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        assert_eq!(snapshot(&fs), after_first);
        assert!(rep.lines.iter().any(|x| x.text == format!("Unchanged: entryswaps.dat in {} client", a().key())), "{:#?}", rep.lines);
    }

    /// Removed accounts (b on u0, the PC's a) are left out of pulls and the status,
    /// and Push skips them as targets, saying nothing about them; nothing of theirs is
    /// written. A removed account is still removed after the game writes its folder again.
    #[test]
    fn pull_and_push_skip_removed() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "old");
        crate::removed::write(&fs, &l, &std::collections::BTreeSet::from([b(), pc_a()])).unwrap();
        let mentions = |rep: &Report, x: &AccountId| rep.lines.iter().any(|r| r.text.contains(&x.key()) || r.text.contains(&x.id));
        let rep = pull_all(&fs, &l, now()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        for k in FileKind::ALL {
            assert_eq!(fs.get(&cur_file(&l, &a(), k)).unwrap(), bytes("game", &a(), k));
            assert_eq!(fs.get(&cur_file(&l, &b(), k)).unwrap(), bytes("old", &b(), k), "b is not pulled");
        }
        assert!(!mentions(&rep, &b()), "{:#?}", rep.lines);
        assert_eq!(count_under(&fs, &backups(&b())), 0);
        // A removed account is not pulled.
        assert_eq!(pull_account(&fs, &l, &pc_a(), now()), Err(Refused::UnknownAccount(pc_a().key())));
        assert_eq!(fs.get(&cur_file(&l, &pc_a(), FileKind::EntrySwaps)).unwrap(), bytes("old", &pc_a(), FileKind::EntrySwaps));
        // The status leaves it out.
        let accts: Vec<AccountId> = status(&fs, &l).unwrap().into_iter().map(|r| r.account).collect();
        assert!(accts.contains(&a()) && accts.contains(&c()));
        assert!(!accts.contains(&b()) && !accts.contains(&pc_a()));
        // Push: the removed target is skipped without a word; the others get their copies.
        let rep = push(&fs, &l, &PushSource::Each, &[a(), b()], Kind::ALL, now(), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        assert!(!mentions(&rep, &b()), "{:#?}", rep.lines);
        for k in FileKind::ALL {
            assert_eq!(fs.get(&game_file(&l, &b(), k)).unwrap(), bytes("game", &b(), k), "b's game folder untouched");
        }
        assert_eq!(fs.get(&game_file(&l, &a(), FileKind::EntrySwaps)).unwrap(), fs.get(&cur_file(&l, &a(), FileKind::EntrySwaps)).unwrap());
        let before = snapshot(&fs);
        let rep = push_pc(&fs, &l, &PushSource::From(a()), &[pc_a()], Kind::ALL, now(), &crate::Versions::default()).unwrap();
        assert!(!mentions(&rep, &pc_a()), "{:#?}", rep.lines);
        assert_eq!(before, snapshot(&fs), "nothing written to the removed PC account");
        // The game writes b's folder again: still removed.
        fs.put(&game_file(&l, &b(), FileKind::EntrySwaps), b"new");
        assert!(!status(&fs, &l).unwrap().iter().any(|r| r.account == b()));
        assert!(crate::removed::read(&fs, &l).contains(&b()));
    }

    /// A `MemFs` whose `is_dir` of one path fails, as a timed-out `su` does.
    pub(crate) struct DirCheckFails<'a>(&'a MemFs, PathBuf);

    impl Fs for DirCheckFails<'_> {
        fn read(&self, p: &Path) -> io::Result<Vec<u8>> { self.0.read(p) }
        fn write(&self, p: &Path, d: &[u8]) -> io::Result<()> { self.0.write(p, d) }
        fn info(&self, p: &Path) -> io::Result<Option<crate::FileInfo>> { self.0.info(p) }
        fn is_dir(&self, p: &Path) -> io::Result<bool> {
            if p == self.1 {
                return Err(io::Error::other("su: timed out"));
            }
            self.0.is_dir(p)
        }
        fn create_dir_all(&self, p: &Path) -> io::Result<()> { self.0.create_dir_all(p) }
        fn fix_app_perms(&self, p: &Path) -> io::Result<Option<String>> { self.0.fix_app_perms(p) }
        fn game_running(&self) -> io::Result<bool> { self.0.game_running() }
        fn stop_game(&self) -> io::Result<()> { self.0.stop_game() }
        fn list_dir(&self, p: &Path) -> io::Result<Vec<String>> { self.0.list_dir(p) }
        fn remove_dir_all(&self, p: &Path) -> io::Result<()> { self.0.remove_dir_all(p) }
        fn create_dir(&self, p: &Path) -> io::Result<()> { self.0.create_dir(p) }
        fn rename_dir(&self, from: &Path, to: &Path, origin: Option<&str>) -> io::Result<()> { self.0.rename_dir(from, to, origin) }
        fn remove_empty_dirs(&self, paths: &[PathBuf]) -> Vec<io::Result<()>> { self.0.remove_empty_dirs(paths) }
    }

    pub(crate) fn failed_texts(rep: &Report) -> Vec<String> {
        rep.lines.iter().filter(|x| !x.ok).map(|x| x.text.clone()).collect()
    }

    pub(crate) fn removed_file(l: &Layout) -> String {
        norm(&l.sync_dir.join(crate::settings::FILE))
    }

    /// R1 gap: a check of the copy folder that fails is a failure, not "not found,
    /// skipped": nothing is deleted and the removed line is kept.
    #[test]
    fn delete_account_fails_when_the_copy_check_fails() {
        let (fs, l) = seeded_for_delete();
        crate::removed::write(&fs, &l, &std::collections::BTreeSet::from([a()])).unwrap();
        let before = snapshot(&fs);
        fs.fail_reads_under(&norm(&l.current_copies(&a())));
        let rep = delete_account(&fs, &l, &a(), DeleteParts::BOTH).unwrap();
        assert_eq!(rep.failures, 1, "{:#?}", rep.lines);
        assert!(failed_texts(&rep)[0].contains("Could not check"), "{:#?}", rep.lines);
        assert!(!rep.lines.iter().any(|x| x.text.contains("not found, skipped")), "{:#?}", rep.lines);
        assert!(rep.lines.iter().all(|x| !matches!(x.subject, Some(Subject::Deleted { .. }))));
        assert_eq!(before, snapshot(&fs), "nothing deleted, the removed line kept");
        assert!(crate::removed::read(&fs, &l).contains(&a()));
        assert!(fs.is_dir(&a().base(&l).unwrap()).unwrap());
        // The plan the dialog shows refuses the same way.
        assert!(matches!(delete_plan(&fs, &l, &a(), true), Err(Refused::CheckFailed(m)) if m.contains("Could not check")));
        // Only the game folder's listing failing counts too: the account can't be told apart.
        let (fs, l) = seeded_for_delete();
        fs.fail_reads_under(&norm(l.users_root(a().place).unwrap()));
        let rep = delete_account(&fs, &l, &a(), DeleteParts::GAME).unwrap();
        assert_eq!(rep.failures, 1, "{:#?}", rep.lines);
    }

    #[test]
    fn delete_plan_refuses_an_unreadable_removed_list() {
        let (fs, l) = seeded_for_delete();
        fs.put(&removed_file(&l), b"");
        fs.fail_reads_under(&removed_file(&l));
        assert!(matches!(delete_plan(&fs, &l, &a(), true), Err(Refused::CheckFailed(m)) if m.contains("settings.txt")));
    }

    #[test]
    fn status_shows_a_failed_check_not_missing() {
        let (fs, l) = seeded();
        // c has no preferences2.dat at all (missing); b's files can't be checked.
        let c_prefs = game_file(&l, &c(), FileKind::Preferences2);
        let kept: Vec<(String, Vec<u8>)> = fs.paths().into_iter().filter(|p| *p != c_prefs).map(|p| (p.clone(), fs.get(&p).unwrap())).collect();
        let fs2 = MemFs::new();
        for (p, d) in &kept {
            fs2.put(p, d);
        }
        fs2.fail_reads_under(&norm(&b().base(&l).unwrap()));
        let rows = status_for(&fs2, &l, &[b(), c()]);
        assert_eq!(rows.len(), 8);
        assert!(rows.iter().filter(|r| r.account == b()).all(|r| r.info.is_err()), "a failed check is an error");
        let prefs = rows.iter().find(|r| r.account == c() && r.kind == FileKind::Preferences2.into()).unwrap();
        assert!(matches!(prefs.info.as_deref(), Ok([])), "a really missing file is missing");
        let swaps = rows.iter().find(|r| r.account == c() && r.kind == FileKind::EntrySwaps.into()).unwrap();
        assert!(matches!(swaps.info.as_deref(), Ok([_])));
        // The strict listing: a settings file that can't be read is an error.
        fs2.put(&removed_file(&l), b"");
        fs2.fail_reads_under(&removed_file(&l));
        assert!(status(&fs2, &l).is_err());
    }

    #[test]
    fn push_reports_a_profile_whose_listing_failed() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "cur");
        fs.fail_reads_under(&norm(l.users_root(Place::U10).unwrap()));
        let before = snapshot(&fs);
        // Not "no game folder for it": the profile couldn't be read.
        let rep = push(&fs, &l, &PushSource::Each, &[a(), c()], Kind::ALL, now(), &crate::Versions::default()).unwrap();
        let failed = failed_texts(&rep);
        assert_eq!(failed.len(), 1, "{:#?}", rep.lines);
        assert!(failed[0].contains("Could not read the accounts on u10"), "{failed:?}");
        assert_eq!(before, snapshot(&fs), "nothing pushed");
    }

    #[test]
    fn pull_fails_when_removed_list_is_unreadable() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "old");
        crate::removed::write(&fs, &l, &std::collections::BTreeSet::from([b()])).unwrap();
        fs.fail_reads_under(&removed_file(&l));
        let before = snapshot(&fs);
        for acct in [a(), pc_a()] {
            let rep = pull_account(&fs, &l, &acct, now()).unwrap();
            let failed = failed_texts(&rep);
            assert_eq!(failed.len(), 1, "{:#?}", rep.lines);
            assert!(failed[0].starts_with("Could not read settings.txt, nothing was copied"), "{failed:?}");
            assert_eq!(rep.lines.len(), 1, "{:#?}", rep.lines);
        }
        assert_eq!(before, snapshot(&fs), "nothing pulled, and no backups made");
    }

    #[test]
    fn push_fails_when_removed_list_is_unreadable() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "cur");
        crate::removed::write(&fs, &l, &std::collections::BTreeSet::from([b()])).unwrap();
        fs.fail_reads_under(&removed_file(&l));
        let before = snapshot(&fs);
        for rep in [
            push(&fs, &l, &PushSource::Each, &[a(), c()], Kind::ALL, now(), &crate::Versions::default()).unwrap(),
            push_pc(&fs, &l, &PushSource::From(a()), &[pc_a()], Kind::ALL, now(), &crate::Versions::default()).unwrap(),
        ] {
            let failed = failed_texts(&rep);
            assert_eq!(failed.len(), 1, "{:#?}", rep.lines);
            assert!(failed[0].starts_with("Could not read settings.txt, nothing was copied"), "{failed:?}");
            assert_eq!(rep.lines.len(), 1, "{:#?}", rep.lines);
        }
        assert_eq!(before, snapshot(&fs), "nothing pushed");
    }

    /// `write_target`'s check of the game folder: a failed check says so; it is not "its
    /// game folder is gone, log in once first".
    #[test]
    fn push_says_a_failed_folder_check_is_not_a_missing_folder() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "cur");
        let flaky = DirCheckFails(&fs, a().base(&l).unwrap());
        let before = snapshot(&fs);
        let rep = push(&flaky, &l, &PushSource::Each, &[a()], Kind::ALL, now(), &crate::Versions::default()).unwrap();
        let failed = failed_texts(&rep);
        assert!(!failed.is_empty(), "{:#?}", rep.lines);
        assert!(failed.iter().all(|t| t.contains("could not check the folder") && !t.contains("is gone")), "{failed:?}");
        assert_eq!(before, snapshot(&fs));
    }

    #[test]
    fn no_root_reports_no_root_not_no_accounts() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "cur");
        fs.set_root(false);
        let before = snapshot(&fs);
        assert_eq!(pull_account(&fs, &l, &a(), now()), Err(Refused::NoRoot));
        assert_eq!(push(&fs, &l, &PushSource::Each, &[a()], Kind::ALL, now(), &crate::Versions::default()), Err(Refused::NoRoot));
        assert_eq!(before, snapshot(&fs), "nothing written without root");
        assert_eq!(Refused::NoRoot.to_string(), "No root access");
        // Root came back ("Check again"): the pull works.
        fs.set_root(true);
        assert_eq!(pull_all(&fs, &l, now()).unwrap().failures, 0);
    }

    #[test]
    fn pull_copies_unparseable_file() {
        let (fs, l) = seeded();
        fs.put(&game_file(&l, &a(), FileKind::Preferences2), b"\x09garbage");
        let rep = pull_all(&fs, &l, now()).unwrap();
        assert_eq!(rep.failures, 0, "{:?}", rep.lines);
        assert_eq!(fs.get(&cur_file(&l, &a(), FileKind::Preferences2)).unwrap(), b"\x09garbage");
    }

    #[test]
    fn push_to_ticked_targets_only() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "cur");
        let rep = push(&fs, &l, &PushSource::From(b()), &[a(), c()], Kind::ALL, now(), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        for k in FileKind::ALL {
            for t in [a(), c()] {
                let want = if k == FileKind::Preferences2 { moved("cur", &b(), "game", &t) } else { bytes("cur", &b(), k) };
                assert_eq!(fs.get(&game_file(&l, &t, k)).unwrap(), want);
            }
            // Untouched: the source's own game folder and the PC.
            assert_eq!(fs.get(&game_file(&l, &b(), k)).unwrap(), bytes("game", &b(), k));
            assert_eq!(fs.get(&game_file(&l, &pc_a(), k)).unwrap(), bytes("game", &pc_a(), k));
        }
        // Backups per target.
        // A snapshot of the three files each (preferences2.dat, which keeps its name and
        // so is unchanged, included).
        assert_eq!(count_under(&fs, &backups(&a())), 3);
        assert_eq!(count_under(&fs, &backups(&c())), 3);
        assert_eq!(count_under(&fs, &backups(&b())), 0);
        assert!(rep.lines.iter().any(|x| x.text == format!("{}'s settings -> u10-12222222222222222222: entryswaps.dat", b().key())));
    }

    /// Counts reads and stats of paths under `prefix`.
    pub(crate) struct CountUnder {
        fs: MemFs,
        prefix: String,
        n: std::sync::atomic::AtomicUsize,
    }

    impl CountUnder {
        fn see(&self, p: &Path) {
            if norm(p).starts_with(&self.prefix) {
                self.n.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
        }
    }

    impl Fs for CountUnder {
        fn read(&self, p: &Path) -> io::Result<Vec<u8>> { self.see(p); self.fs.read(p) }
        fn write(&self, p: &Path, d: &[u8]) -> io::Result<()> { self.fs.write(p, d) }
        fn info(&self, p: &Path) -> io::Result<Option<crate::FileInfo>> { self.see(p); self.fs.info(p) }
        fn is_dir(&self, p: &Path) -> io::Result<bool> { self.fs.is_dir(p) }
        fn create_dir_all(&self, p: &Path) -> io::Result<()> { self.fs.create_dir_all(p) }
        fn fix_app_perms(&self, p: &Path) -> io::Result<Option<String>> { self.fs.fix_app_perms(p) }
        fn game_running(&self) -> io::Result<bool> { self.fs.game_running() }
        fn stop_game(&self) -> io::Result<()> { self.fs.stop_game() }
        fn list_dir(&self, p: &Path) -> io::Result<Vec<String>> { self.fs.list_dir(p) }
        fn remove_dir_all(&self, p: &Path) -> io::Result<()> { self.fs.remove_dir_all(p) }
        fn create_dir(&self, p: &Path) -> io::Result<()> { self.fs.create_dir(p) }
        fn rename_dir(&self, from: &Path, to: &Path, origin: Option<&str>) -> io::Result<()> { self.fs.rename_dir(from, to, origin) }
        fn remove_empty_dirs(&self, paths: &[PathBuf]) -> Vec<io::Result<()>> { self.fs.remove_empty_dirs(paths) }
    }

    /// One source pushed to several targets: its copies are read once (an info and a read
    /// per file), not once per target.
    #[test]
    fn push_from_one_source_reads_its_copies_once() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "cur");
        let prefix = format!("{}/", norm(&l.current_copies(&b())));
        let fs = CountUnder { fs, prefix, n: Default::default() };
        let rep = push(&fs, &l, &PushSource::From(b()), &[a(), c()], Kind::ALL, now(), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        // And its Highlights folder listed with the first target's (and once more as it is
        // read: no job's `CachedFs` here to answer that from memory).
        assert_eq!(fs.n.load(std::sync::atomic::Ordering::Relaxed), 2 * FileKind::ALL.len() + 2);
    }

    #[test]
    fn push_refuses_undiscovered_target() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "cur");
        let before = snapshot(&fs);
        // An empty folder, a made-up id, and the PC (not a phone account).
        for bad in [AccountId::new(Place::U0, "555"), AccountId::new(Place::U10, "999"), pc_a()] {
            let r = push(&fs, &l, &PushSource::Each, &[a(), bad.clone()], Kind::ALL, now(), &crate::Versions::default());
            assert_eq!(r, Err(Refused::UnknownAccount(bad.key())));
            assert_eq!(before, snapshot(&fs), "nothing written for {bad:?}");
        }
        assert!(!fs.is_dir(Path::new(&format!("{}/999", l.u10_users.display()))).unwrap(), "no users/<id> made");
    }

    #[test]
    fn push_refused_while_game_runs() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "cur");
        fs.set_running(true);
        let before = snapshot(&fs);
        let r = push(&fs, &l, &PushSource::Each, &[a(), b(), c()], Kind::ALL, now(), &crate::Versions::default());
        assert_eq!(r, Err(Refused::GameRunning));
        assert_eq!(before, snapshot(&fs));
        let r = push_pc(&fs, &l, &PushSource::Each, &[pc_a()], Kind::ALL, now(), &crate::Versions::default());
        assert_eq!(r, Err(Refused::GameRunning));
        assert_eq!(before, snapshot(&fs));
    }

    #[test]
    fn each_to_itself() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "cur");
        let rep = push(&fs, &l, &PushSource::Each, &[a(), b(), c(), a()], Kind::ALL, now(), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        for acct in [a(), b(), c()] {
            for k in FileKind::ALL {
                assert_eq!(fs.get(&game_file(&l, &acct, k)).unwrap(), bytes("cur", &acct, k));
            }
            assert_eq!(count_under(&fs, &backups(&acct)), 3, "a repeated target is written once");
        }
    }

    #[test]
    fn push_continues_after_missing_source() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "cur");
        let missing = cur_file(&l, &c(), FileKind::EntrySwapsAlt);
        let fs2 = without(&fs, &missing);
        let rep = push(&fs2, &l, &PushSource::Each, &[a(), c()], Kind::ALL, now(), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 1, "{:?}", rep.lines);
        assert!(rep.lines.iter().any(|x| !x.ok && x.text.contains("entryswapsalt.dat") && x.text.contains(&c().key())), "{:?}", rep.lines);
        let written = [a(), c()]
            .iter()
            .flat_map(|t| FileKind::ALL.iter().map(move |k| (t.clone(), *k)))
            .filter(|(t, k)| fs2.get(&game_file(&l, t, *k)) == Some(bytes("cur", t, *k)))
            .count();
        assert_eq!(written, 5);
    }

    #[test]
    fn backup_failure_blocks_overwrite() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "cur");
        fs.fail_writes_under(&backups(&a()));
        let rep = push(&fs, &l, &PushSource::Each, &[a(), c()], Kind::ALL, now(), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 1, "one line for the account's snapshot: {:?}", rep.lines);
        for k in FileKind::ALL {
            assert_eq!(fs.get(&game_file(&l, &a(), k)).unwrap(), bytes("game", &a(), k));
            assert_eq!(fs.get(&game_file(&l, &c(), k)).unwrap(), bytes("cur", &c(), k));
        }
        assert!(rep.lines.iter().any(|x| x.text.starts_with("Could not back up")));
    }

    #[test]
    fn pc_ops_per_pc_account() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "old");
        let rep = pull_all_pc(&fs, &l, now()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        for k in FileKind::ALL {
            assert_eq!(fs.get(&cur_file(&l, &pc_a(), k)).unwrap(), bytes("game", &pc_a(), k));
            // The phone copy of the same id is its own.
            assert_eq!(fs.get(&cur_file(&l, &a(), k)).unwrap(), bytes("old", &a(), k));
        }
        let rep = push_pc(&fs, &l, &PushSource::From(a()), &[pc_a()], Kind::ALL, now(), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        for k in FileKind::ALL {
            let want = if k == FileKind::Preferences2 { moved("old", &a(), "game", &pc_a()) } else { bytes("old", &a(), k) };
            assert_eq!(fs.get(&game_file(&l, &pc_a(), k)).unwrap(), want);
            assert_eq!(fs.get(&game_file(&l, &a(), k)).unwrap(), bytes("game", &a(), k));
        }
        assert_eq!(push_pc(&fs, &l, &PushSource::Each, &[a()], Kind::ALL, now(), &crate::Versions::default()), Err(Refused::UnknownAccount(a().key())));
    }

    #[test]
    fn pc_ops_refused_without_pc_users() {
        let fs = MemFs::new();
        let l = Layout::android_default();
        assert!(l.pc_users.is_none());
        assert_eq!(push_pc(&fs, &l, &PushSource::Each, &[pc_a()], Kind::ALL, now(), &crate::Versions::default()), Err(Refused::NoPcClient));
    }

    #[test]
    fn save_game_mirrors_to_current_and_skips_unchanged() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "old");
        // entryswapsalt.dat is unchanged, in the game and in the copy.
        fs.put(&cur_file(&l, &b(), FileKind::EntrySwapsAlt), &bytes("game", &b(), FileKind::EntrySwapsAlt));
        let files: Vec<(FileKind, Vec<u8>)> = FileKind::ALL
            .iter()
            .map(|k| if *k == FileKind::EntrySwapsAlt { (*k, bytes("game", &b(), *k)) } else { (*k, bytes("new", &b(), *k)) })
            .collect();
        let rep = save_profile(&fs, &l, &SaveTarget::Game(b()), &files, &[], now(), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:?}", rep.lines);
        for k in [FileKind::EntrySwaps, FileKind::Preferences2] {
            assert_eq!(fs.get(&game_file(&l, &b(), k)).unwrap(), bytes("new", &b(), k));
            assert_eq!(fs.get(&cur_file(&l, &b(), k)).unwrap(), bytes("new", &b(), k));
            assert_eq!(fs.get(&game_file(&l, &a(), k)).unwrap(), bytes("game", &a(), k), "other u0 account untouched");
        }
        let alt = FileKind::EntrySwapsAlt;
        assert_eq!(fs.get(&game_file(&l, &b(), alt)).unwrap(), bytes("game", &b(), alt));
        assert_eq!(fs.get(&cur_file(&l, &b(), alt)).unwrap(), bytes("game", &b(), alt));
        assert!(rep.lines.iter().any(|x| x.text == "Unchanged: entryswapsalt.dat"));
        // A snapshot of the three game files; the copy gets none.
        assert_eq!(count_under(&fs, &backups(&b())), 3);
    }

    /// C2: a game save whose write to the copy failed left the copy stale. The next save
    /// finds the game file unchanged but still brings the copy in line (without a backup of
    /// it), so a later push can't put the old file back. Without copies, none are made.
    #[test]
    fn save_game_updates_a_stale_copy_of_an_unchanged_game_file() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "old");
        let k = FileKind::EntrySwaps;
        let new = bytes("new", &b(), k);
        // The earlier save wrote the game file only.
        fs.put(&game_file(&l, &b(), k), &new);
        let rep = save_profile(&fs, &l, &SaveTarget::Game(b()), &[(k, new.clone())], &[], now(), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        assert_eq!(fs.get(&cur_file(&l, &b(), k)).unwrap(), new, "the copy is brought in line");
        let mirror = Subject::Copied { from: End::Edited(k.file_name().into()), to: End::Copy { account: b(), path: l.current_path(&b(), k) } };
        assert!(rep.lines.iter().any(|x| x.subject == Some(mirror.clone())), "{:#?}", rep.lines);
        assert_eq!(count_under(&fs, &backups(&b())), 0, "the old copy is not backed up");
        // In line already: nothing written.
        let before = snapshot(&fs);
        save_profile(&fs, &l, &SaveTarget::Game(b()), &[(k, new.clone())], &[], now(), &crate::Versions::default()).unwrap();
        assert_eq!(snapshot(&fs), before);
        // An account without copies gets none.
        fs.put(&game_file(&l, &c(), k), &new);
        let fs = without(&fs, &cur_file(&l, &c(), k));
        let fs = without(&fs, &cur_file(&l, &c(), FileKind::EntrySwapsAlt));
        let fs = without(&fs, &cur_file(&l, &c(), FileKind::Preferences2));
        let rep = save_profile(&fs, &l, &SaveTarget::Game(c()), &[(k, new)], &[], now(), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        assert!(!fs.is_dir(&l.current_copies(&c())).unwrap());
    }

    /// I1: a job that read the game files before its game check (the editor's disk check,
    /// then the save, in one job's memory) never backs up or compares those bytes: the
    /// game may have written the file as it exited, between the read and the check. The
    /// backup holds the bytes the save overwrites, and a save of the stale bytes is no
    /// "Unchanged".
    #[test]
    fn a_save_backs_up_what_the_game_wrote_before_its_check() {
        let (mem, l) = seeded();
        let mem = std::sync::Arc::new(mem);
        let k = FileKind::EntrySwaps;
        let dst = game_file(&l, &c(), k);
        let fs = crate::cache::CachedFs::new(mem.clone());
        let stale = fs.read(Path::new(&dst)).unwrap();
        // The game writes its file as it exits, then the save's game check says closed.
        mem.put(&dst, b"written on exit");
        let rep = save_profile(&fs, &l, &SaveTarget::Game(c()), &[(k, b"1\nsaved\n".to_vec())], &[], now(), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        assert_eq!(mem.get(&dst).unwrap(), b"1\nsaved\n");
        let backed: Vec<Vec<u8>> = snapshot(&mem).into_iter().filter(|(p, _)| p.starts_with(&backups(&c())) && !is_mark(p)).filter_map(|(_, d)| d).collect();
        assert!(backed.iter().any(|d| d == b"written on exit"), "the overwritten bytes are backed up");
        assert!(!backed.contains(&stale), "never the bytes read before the check");
        // Saving the stale bytes writes them: the game file no longer holds them.
        let fs = crate::cache::CachedFs::new(mem.clone());
        fs.read(Path::new(&dst)).unwrap();
        mem.put(&dst, b"written on exit again");
        let rep = save_profile(&fs, &l, &SaveTarget::Game(c()), &[(k, b"1\nsaved\n".to_vec())], &[], now(), &crate::Versions::default()).unwrap();
        assert!(!rep.lines.iter().any(|x| x.text.starts_with("Unchanged")), "{:#?}", rep.lines);
        assert_eq!(mem.get(&dst).unwrap(), b"1\nsaved\n");
    }

    #[test]
    fn save_game_never_creates_an_account_folder() {
        let (fs, l) = seeded();
        let ghost = AccountId::new(Place::U0, "42");
        let rep = save_profile(&fs, &l, &SaveTarget::Game(ghost.clone()), &[(FileKind::EntrySwaps, b"1\nx\n".to_vec())], &[], now(), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 1, "{:?}", rep.lines);
        assert!(!fs.is_dir(&ghost.base(&l).unwrap()).unwrap());
    }

    #[test]
    fn force_close_stops_and_rechecks() {
        let fs = MemFs::new();
        fs.set_running(true);
        let rep = force_close_game(&fs);
        assert_eq!(fs.stops(), 1);
        assert_eq!(rep.failures, 0);
        assert_eq!(rep.lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(), ["Game closed."]);
        assert!(!fs.game_running().unwrap());
    }

    #[test]
    fn force_close_reports_still_running() {
        struct Stubborn(MemFs);
        impl Fs for Stubborn {
            fn read(&self, p: &Path) -> io::Result<Vec<u8>> { self.0.read(p) }
            fn write(&self, p: &Path, d: &[u8]) -> io::Result<()> { self.0.write(p, d) }
            fn info(&self, p: &Path) -> io::Result<Option<crate::FileInfo>> { self.0.info(p) }
            fn is_dir(&self, p: &Path) -> io::Result<bool> { self.0.is_dir(p) }
            fn create_dir_all(&self, p: &Path) -> io::Result<()> { self.0.create_dir_all(p) }
            fn fix_app_perms(&self, p: &Path) -> io::Result<Option<String>> { self.0.fix_app_perms(p) }
            fn game_running(&self) -> io::Result<bool> { Ok(true) }
            fn stop_game(&self) -> io::Result<()> { self.0.stop_game() }
            fn list_dir(&self, p: &Path) -> io::Result<Vec<String>> { self.0.list_dir(p) }
            fn remove_dir_all(&self, p: &Path) -> io::Result<()> { self.0.remove_dir_all(p) }
            fn create_dir(&self, p: &Path) -> io::Result<()> { self.0.create_dir(p) }
            fn rename_dir(&self, from: &Path, to: &Path, origin: Option<&str>) -> io::Result<()> { self.0.rename_dir(from, to, origin) }
            fn remove_empty_dirs(&self, paths: &[PathBuf]) -> Vec<io::Result<()>> { self.0.remove_empty_dirs(paths) }
        }
        let rep = force_close_game(&Stubborn(MemFs::new()));
        assert_eq!(rep.failures, 1);
        assert_eq!(rep.lines[0].text, "The game is still running.");
        assert!(!rep.lines[0].ok);
    }

    /// C10: without root, a game save and a delete say so, not "the game is running" (an
    /// unanswered game check reads as running), and change nothing.
    #[test]
    fn save_and_delete_without_root_say_no_root() {
        let (fs, l) = seeded_for_delete();
        fs.set_root(false);
        let before = snapshot(&fs);
        let files = vec![(FileKind::EntrySwaps, b"1\nzzz\n".to_vec())];
        assert_eq!(save_profile(&fs, &l, &SaveTarget::Game(c()), &files, &[], now(), &crate::Versions::default()), Err(Refused::NoRoot));
        assert_eq!(delete_account(&fs, &l, &a(), DeleteParts::ALL), Err(Refused::NoRoot));
        assert_eq!(delete_account(&fs, &l, &a(), DeleteParts::COPY), Err(Refused::NoRoot));
        assert_eq!(before, snapshot(&fs));
        assert_eq!(Refused::NoRoot.to_string(), crate::NO_ROOT);
    }

    /// M3: saving into a PC client account folder (`<pc users>/<id>`, however spelled) is
    /// refused while the client runs, whoever calls it; any other folder is not.
    #[test]
    fn save_into_a_pc_account_folder_is_refused_while_the_game_runs() {
        let (fs, l) = seeded();
        fs.set_running(true);
        let before = snapshot(&fs);
        let files = vec![(FileKind::EntrySwaps, b"1\nzzz\n".to_vec())];
        let dir = pc_a().base(&l).unwrap();
        let spelled = PathBuf::from(format!("{}/", norm(&dir).to_uppercase()));
        for dir in [dir, spelled] {
            let target = SaveTarget::Folder { dir: dir.clone(), backup_dir: l.backup_dir_for(&pc_a()) };
            assert_eq!(save_profile(&fs, &l, &target, &files, &[], now(), &crate::Versions::default()), Err(Refused::GameRunning), "{dir:?}");
        }
        assert_eq!(before, snapshot(&fs));
        fs.mkdir("/out");
        let other = SaveTarget::Folder { dir: PathBuf::from("/out"), backup_dir: PathBuf::from("/bk") };
        assert_eq!(save_profile(&fs, &l, &other, &files, &[], now(), &crate::Versions::default()).unwrap().failures, 0);
        assert!(save_profile(&fs, &l, &SaveTarget::current(&l, &pc_a()), &files, &[], now(), &crate::Versions::default()).is_ok(), "its copy is not the game's");
    }

    #[test]
    fn save_refused_when_game_running() {
        let (fs, l) = seeded();
        fs.set_running(true);
        let before = snapshot(&fs);
        let files = vec![(FileKind::EntrySwaps, b"1\nzzz\n".to_vec())];
        let r = save_profile(&fs, &l, &SaveTarget::Game(c()), &files, &[], now(), &crate::Versions::default());
        assert_eq!(r.unwrap_err(), Refused::GameRunning);
        assert_eq!(before, snapshot(&fs));
    }

    #[test]
    fn save_to_folder_with_game_names_and_status_rows() {
        let (fs, l) = seeded();
        fs.mkdir("/out");
        let files = vec![(FileKind::EntrySwaps, b"1\nabc\n".to_vec())];
        fs.put("/out/entryswaps.dat", b"1\nold\n");
        let target = SaveTarget::Folder { dir: PathBuf::from("/out"), backup_dir: PathBuf::from("/bk") };
        let rep = save_profile(&fs, &l, &target, &files, &[], now(), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 0);
        assert_eq!(fs.get("/out/entryswaps.dat").unwrap(), b"1\nabc\n");
        assert_eq!(fs.get("/bk/2026-12-03_10-00-00Z/entryswaps.dat").unwrap(), b"1\nold\n");
        // current/<key>/ with game names.
        let cur = SaveTarget::current(&l, &b());
        fs.mkdir(&norm(&l.current_copies(&b())));
        save_profile(&fs, &l, &cur, &files, &[], now(), &crate::Versions::default()).unwrap();
        assert_eq!(fs.get(&cur_file(&l, &b(), FileKind::EntrySwaps)).unwrap(), b"1\nabc\n");
        assert!(cur.is_current_of(&l, &b()) && !cur.is_current_of(&l, &a()));
        assert!(!target.is_current_of(&l, &b()));
        // The original u0 account's working copies are a folder like any other's.
        let SaveTarget::Folder { dir, backup_dir } = SaveTarget::current(&l, &a()) else { panic!() };
        assert_eq!((dir, backup_dir), (l.current_dir().join(a().key()), l.backup_dir_for(&a())));

        fs.put(&game_file(&l, &a(), FileKind::EntrySwaps), b"x");
        let rows = status(&fs, &l).unwrap();
        assert_eq!(rows.len(), 16, "four accounts");
        let r = rows.iter().find(|r| r.account == a() && r.kind == FileKind::EntrySwaps.into()).unwrap();
        assert_eq!(r.info.as_ref().unwrap()[0].1.size, 1);
        assert!(rows.iter().any(|r| r.account == pc_a()));
    }

    #[test]
    fn every_account_uses_its_own_folder() {
        let (fs, l) = seeded();
        let rep = pull_all(&fs, &l, now()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        // The original u0/u10 accounts as any other: current/<key>/ with game names.
        for (acct, key) in [(a(), "u0-5555555555555555555"), (c(), "u10-12222222222222222222"), (b(), &format!("u0-{}", b().id) as &str)] {
            let copy = format!("{SYNC}/current/{key}/entryswaps.dat");
            assert_eq!(fs.get(&copy).unwrap(), bytes("game", &acct, FileKind::EntrySwaps));
            assert!(rep.lines.iter().any(|x| x.text == format!("{key}: entryswaps.dat -> current/{key}/")), "{key}");
        }
        assert!(!fs.paths().iter().any(|p| p.strip_prefix(&format!("{SYNC}/current/")).is_some_and(|r| !r.contains('/'))), "no flat copies");
        // Push the original u0 copy to the other u0 account and back.
        let rep = push(&fs, &l, &PushSource::From(a()), &[b()], Kind::ALL, now(), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        assert_eq!(fs.get(&game_file(&l, &b(), FileKind::EntrySwaps)).unwrap(), bytes("game", &a(), FileKind::EntrySwaps));
        let rep = push(&fs, &l, &PushSource::From(b()), &[a()], Kind::ALL, now(), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        assert_eq!(fs.get(&game_file(&l, &a(), FileKind::Preferences2)).unwrap(), bytes("game", &a(), FileKind::Preferences2));
        // Backups: osrs_backups/<key> for each.
        // A snapshot of the three files each.
        assert_eq!(count_under(&fs, &format!("{SYNC}/osrs_backups/{}/", a().key())), 3);
        assert_eq!(count_under(&fs, &format!("{SYNC}/osrs_backups/u0-{}/", b().id)), 3);
        assert!(!fs.paths().iter().any(|p| p.starts_with(&format!("{SYNC}/osrs_backups/u0/"))));
    }

    /// The PC flows touch only the PC accounts' copies, even the u0 account sharing the
    /// PC account's id.
    #[test]
    fn pc_flows_leave_the_phone_copies_alone() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "cur");
        let phone = |fs: &MemFs| -> Vec<(String, Option<Vec<u8>>)> {
            snapshot(fs).into_iter().filter(|(p, _)| [a(), b(), c()].iter().any(|x| p.contains(&format!("/{}/", x.key())))).collect()
        };
        let before = phone(&fs);
        assert_eq!(before.len(), 9);
        let rep = pull_all_pc(&fs, &l, now()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        let rep = push_pc(&fs, &l, &PushSource::Each, &[pc_a()], Kind::ALL, now(), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        assert_eq!(phone(&fs), before);
        let pc_copy = format!("{SYNC}/current/pc-5555555555555555555/entryswaps.dat");
        assert_eq!(fs.get(&pc_copy).unwrap(), bytes("game", &pc_a(), FileKind::EntrySwaps));
        // Only an explicit From(u0) push reads the u0 copy into the PC.
        push_pc(&fs, &l, &PushSource::From(a()), &[pc_a()], Kind::ALL, now(), &crate::Versions::default()).unwrap();
        assert_eq!(fs.get(&game_file(&l, &pc_a(), FileKind::EntrySwaps)).unwrap(), bytes("cur", &a(), FileKind::EntrySwaps));
        assert_eq!(phone(&fs), before);
    }

    #[test]
    fn missing_account_file_is_a_neutral_skip() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "cur");
        let fs = without(&fs, &game_file(&l, &b(), FileKind::EntrySwapsAlt));
        let skip = format!("u0-{}: no entryswapsalt.dat (skipped)", b().id);
        let rep = pull_all(&fs, &l, now()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        let skipped = Subject::Skipped { account: b(), name: "entryswapsalt.dat".into() };
        assert!(rep.lines.iter().any(|x| x.ok && x.text == skip && x.subject == Some(skipped.clone())), "{:#?}", rep.lines);
        assert_eq!(fs.get(&cur_file(&l, &b(), FileKind::EntrySwapsAlt)).unwrap(), bytes("cur", &b(), FileKind::EntrySwapsAlt));
        // Push with no copy of the file either: skipped, nothing made in the game folder.
        let fs = without(&fs, &cur_file(&l, &b(), FileKind::EntrySwapsAlt));
        let rep = push(&fs, &l, &PushSource::Each, &[b()], Kind::ALL, now(), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        assert!(rep.lines.iter().any(|x| x.ok && x.subject == Some(skipped.clone())), "{:#?}", rep.lines);
        assert!(fs.get(&game_file(&l, &b(), FileKind::EntrySwapsAlt)).is_none(), "nothing to create it from");
        // A missing source copy for a file the account has is still a failure.
        let fs = without(&fs, &cur_file(&l, &b(), FileKind::EntrySwaps));
        let rep = push(&fs, &l, &PushSource::Each, &[b()], Kind::ALL, now(), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 1, "{:#?}", rep.lines);
        assert_eq!(fs.get(&game_file(&l, &b(), FileKind::EntrySwaps)).unwrap(), bytes("game", &b(), FileKind::EntrySwaps));
    }

    /// Copying the main account's swaps to an alt that never saved any: the file is
    /// created in the alt's (discovered) game folder through the normal write path.
    #[test]
    fn push_creates_a_file_the_target_lacks() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "cur");
        let fs = without(&fs, &game_file(&l, &b(), FileKind::EntrySwaps));
        let rep = push(&fs, &l, &PushSource::From(a()), &[b()], Kind::ALL, now(), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        assert_eq!(fs.get(&game_file(&l, &b(), FileKind::EntrySwaps)).unwrap(), bytes("cur", &a(), FileKind::EntrySwaps));
        let created = rep.lines.iter().find(|x| x.text == format!("{}'s settings -> {}: entryswaps.dat (new file)", a().key(), b().key())).expect("a created line");
        let from = End::Copy { account: a(), path: l.current_path(&a(), FileKind::EntrySwaps) };
        let to = End::Game { account: b(), name: RelName::of(FileKind::EntrySwaps) };
        assert_eq!(created.subject, Some(Subject::Created { from, to }));
        // Nothing to back up for the new file; the snapshot holds the two it had.
        assert_eq!(count_under(&fs, &backups(&b())), 2);
        // The same on the PC, and the account folder itself is never made.
        let fs = without(&fs, &game_file(&l, &pc_a(), FileKind::Preferences2));
        let rep = push_pc(&fs, &l, &PushSource::From(a()), &[pc_a()], Kind::ALL, now(), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        // A created preferences2.dat has no name to keep: it is empty.
        let made = fs.get(&game_file(&l, &pc_a(), FileKind::Preferences2)).unwrap();
        assert_eq!(made, with_name_of(&bytes("cur", &a(), FileKind::Preferences2), None, &crate::Versions::default()).unwrap());
        assert_eq!(osrs_formats::Prefs::read_str(&made, crate::accounts::NAME_KEY).as_deref(), Some(""));
        let ghost = AccountId::new(Place::U10, "999");
        assert_eq!(push(&fs, &l, &PushSource::From(a()), std::slice::from_ref(&ghost), Kind::ALL, now(), &crate::Versions::default()), Err(Refused::UnknownAccount(ghost.key())));
        assert!(!fs.is_dir(&ghost.base(&l).unwrap()).unwrap());
    }

    #[test]
    fn one_operation_shares_one_round() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "cur");
        // A set of now() is there: the next operation's set in the same second is `_2`,
        // so each listed set is one operation's.
        let ts = "2026-12-03_10-00-00Z";
        fs.put(&format!("{}{ts}/entryswaps.dat", backups(&a())), b"earlier");
        // A pull backs up nothing: it writes only the copy.
        let rep = pull_all(&fs, &l, now()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        assert_eq!(crate::backup::list_backups(&fs, &l, &a()).len(), 1);
        // A push into the game (of changed copies), then a restore to the game, in the
        // same second: rounds 2 and 3, each whole.
        seed_current(&fs, &l, "next");
        let rep = push(&fs, &l, &PushSource::Each, &[a()], Kind::ALL, now(), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        let shape: Vec<(u32, usize)> = crate::backup::list_backups(&fs, &l, &a()).iter().map(|s| (s.round, s.files.len())).collect();
        assert_eq!(shape, [(2, 3), (1, 1)]);
        let set = crate::backup::list_backups(&fs, &l, &a()).into_iter().find(|s| s.round == 2).unwrap();
        crate::restore_to_game(&fs, &l, &a(), &set, now(), &crate::Versions::default()).unwrap();
        let shape: Vec<(u32, usize)> = crate::backup::list_backups(&fs, &l, &a()).iter().map(|s| (s.round, s.files.len())).collect();
        assert_eq!(shape, [(3, 3), (2, 3), (1, 1)]);
        // A game save: the game files' snapshot is one whole round, and b's copies, edited
        // since their pull ("next"), share the next one.
        let files: Vec<(FileKind, Vec<u8>)> = FileKind::ALL.iter().map(|k| (*k, bytes("new", &b(), *k))).collect();
        save_profile(&fs, &l, &SaveTarget::Game(b()), &files, &[], now(), &crate::Versions::default()).unwrap();
        let sets = crate::backup::list_backups(&fs, &l, &b());
        let shape: Vec<(u32, usize)> = sets.iter().map(|s| (s.round, s.files.len())).collect();
        assert_eq!(shape, [(2, 3), (1, 3)]);
        assert_eq!(fs.get(&norm(&sets[1].files[0].path)).unwrap(), bytes("game", &b(), FileKind::EntrySwaps), "the game's");
        assert_eq!(fs.get(&norm(&sets[0].files[0].path)).unwrap(), bytes("next", &b(), FileKind::EntrySwaps), "the copy's");
    }

    /// `n` old backups of `a`'s entryswaps.dat, one a day from 1 November 2026 (10:00).
    pub(crate) fn old_backups(fs: &MemFs, acct: &AccountId, n: u32) -> Vec<String> {
        (1..=n)
            .map(|d| {
                let p = format!("{}2026-11-{d:02}_10-00-00Z/entryswaps.dat", backups(acct));
                fs.put(&p, format!("1\nold {d}\n").as_bytes());
                p
            })
            .collect()
    }

    /// `acct`'s entryswaps.dat backups, oldest first.
    pub(crate) fn swaps_backups(fs: &MemFs, acct: &AccountId) -> Vec<String> {
        fs.paths().into_iter().filter(|p| p.starts_with(&backups(acct)) && p.ends_with("/entryswaps.dat")).collect()
    }

    /// What each prune line says went: account, how many sets, and the range of times.
    pub(crate) type PrunedLine = (AccountId, usize, DateTime<Utc>, DateTime<Utc>);
    pub(crate) fn pruned(rep: &Report) -> Vec<PrunedLine> {
        rep.lines
            .iter()
            .filter_map(|x| match &x.subject {
                Some(Subject::Pruned { account, count, oldest, newest }) => Some((account.clone(), *count, *oldest, *newest)),
                _ => None,
            })
            .collect()
    }

    pub(crate) fn keep_last(fs: &MemFs, l: &Layout, n: u32) {
        crate::retention::write(fs, l, crate::retention::Keep::Last(n)).unwrap();
    }

    /// After a push, a save and a restore, each account they backed up keeps
    /// only the newest N backups (snapshot sets); the run's own backups stay, and its report
    /// lists what was deleted. Other accounts are not touched.
    #[test]
    fn every_operation_that_backs_up_prunes_to_the_setting() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "old");
        let old = old_backups(&fs, &a(), 6);
        let b_old = old_backups(&fs, &b(), 7);
        keep_last(&fs, &l, 5);
        // Push: every copy differs from its game file, so every account gets a backup;
        // a and b each have more entryswaps.dat backups than N.
        let rep = push(&fs, &l, &PushSource::Each, &[a(), b(), c()], Kind::ALL, now(), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        let made = format!("{}2026-12-03_10-00-00Z/entryswaps.dat", backups(&a()));
        assert_eq!(swaps_backups(&fs, &a()), [&old[2..], std::slice::from_ref(&made)].concat(), "the 2 oldest went");
        assert_eq!(swaps_backups(&fs, &b()).len(), 5);
        let at = |p: &String| crate::backup::parse_backup_path(Path::new(p)).unwrap().2;
        let got = pruned(&rep);
        assert!(got.contains(&(a(), 2, at(&old[0]), at(&old[1]))), "{got:#?}");
        assert!(got.contains(&(b(), 3, at(&b_old[0]), at(&b_old[2]))), "{got:#?}");
        let said = rep.lines.iter().filter(|l| l.text.contains("deleted")).map(|l| l.text.clone()).collect::<Vec<_>>();
        assert!(!said.iter().any(|t| t.contains("Z/entryswaps")), "names go to the log, not the report: {said:#?}");
        // Push (changed copies): a gets a game backup in the same second, round 2.
        seed_current(&fs, &l, "next");
        let rep = push(&fs, &l, &PushSource::Each, &[a()], Kind::ALL, now(), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        assert_eq!(swaps_backups(&fs, &a()).len(), 5);
        assert!(!fs.paths().contains(&old[2]), "the oldest went");
        assert_eq!(pruned(&rep), [(a(), 1, at(&old[2]), at(&old[2]))]);
        // A game save backs up the game file: one more, the oldest goes.
        let files = vec![(FileKind::EntrySwaps, b"1\nsaved\n".to_vec())];
        let rep = save_profile(&fs, &l, &SaveTarget::Game(a()), &files, &[], now(), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        let left = swaps_backups(&fs, &a());
        assert_eq!(left.len(), 5);
        assert_eq!(pruned(&rep), [(a(), 1, at(&old[3]), at(&old[3]))]);
        // A restore backs up the game file first: one more, the oldest goes.
        let set = crate::backup::list_backups(&fs, &l, &a()).into_iter().find(|s| s.round == 1).unwrap();
        let rep = crate::restore_to_game(&fs, &l, &a(), &set, now(), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        assert_eq!(swaps_backups(&fs, &a()).len(), 5);
        assert_eq!(pruned(&rep), [(a(), 1, at(&old[4]), at(&old[4]))]);
        // c had only its own new backups: nothing of it went.
        assert!(!rep.lines.iter().any(|x| matches!(&x.subject, Some(Subject::Pruned { account, .. }) if *account == c())));
    }

    /// Forever (the default, or no setting at all) never deletes a backup.
    #[test]
    fn forever_never_prunes() {
        for setting in [None, Some(crate::retention::Keep::Forever)] {
            let (fs, l) = seeded();
            seed_current(&fs, &l, "old");
            if let Some(k) = setting {
                crate::retention::write(&fs, &l, k).unwrap();
            }
            old_backups(&fs, &a(), 30);
            let rep = push(&fs, &l, &PushSource::Each, &[a()], Kind::ALL, now(), &crate::Versions::default()).unwrap();
            assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
            assert_eq!(swaps_backups(&fs, &a()).len(), 31);
            assert!(pruned(&rep).is_empty());
        }
    }

    /// A backup the running operation made is never deleted, even when its name is the
    /// oldest (a clock set back). Nor is any other of its account: pruning them would make
    /// the next run delete the fresh one, so that account is left alone and Results says so.
    #[test]
    fn a_backup_just_made_is_never_pruned() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "old");
        let later: Vec<String> = (1..=6)
            .map(|d| {
                let p = format!("{}2027-01-{d:02}_10-00-00Z/entryswaps.dat", backups(&a()));
                fs.put(&p, b"later");
                p
            })
            .collect();
        keep_last(&fs, &l, 5);
        let rep = push(&fs, &l, &PushSource::Each, &[a()], Kind::ALL, now(), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        let made = format!("{}2026-12-03_10-00-00Z/entryswaps.dat", backups(&a()));
        assert_eq!(swaps_backups(&fs, &a()), [&[made][..], &later[..]].concat(), "none deleted");
        let skipped: Vec<&ReportLine> = rep.lines.iter().filter(|x| matches!(x.subject, Some(Subject::PruneSkipped { .. }))).collect();
        assert_eq!(skipped.len(), 1, "{:#?}", rep.lines);
        assert_eq!(skipped[0].subject, Some(Subject::PruneSkipped { account: a() }));
        assert!(skipped[0].ok);
        assert!(!rep.lines.iter().any(|x| matches!(x.subject, Some(Subject::Pruned { .. }))), "{:#?}", rep.lines);
        // With the clock right again, the next run's backup is the newest: the oldest go.
        seed_current(&fs, &l, "newer");
        let later_now = chrono::NaiveDate::from_ymd_opt(2027, 2, 1).unwrap().and_hms_opt(9, 0, 0).unwrap().and_utc();
        let rep = push(&fs, &l, &PushSource::Each, &[a()], Kind::ALL, later_now, &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        assert_eq!(swaps_backups(&fs, &a()).len(), 5);
        assert!(!swaps_backups(&fs, &a()).contains(&later[0]));
    }

    /// A set is whole: a file whose newest backup already holds its bytes is in the
    /// run's snapshot all the same, and restoring that set puts back every file.
    #[test]
    fn a_set_holds_every_file_even_one_backed_up_before() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "old");
        // entryswaps.dat's newest backup is the game file as it is.
        fs.put(&format!("{}2026-12-01_12-00-00Z/entryswaps.dat", backups(&a())), &bytes("game", &a(), FileKind::EntrySwaps));
        assert_eq!(push(&fs, &l, &PushSource::Each, &[a()], Kind::ALL, now(), &crate::Versions::default()).unwrap().failures, 0);
        let sets = crate::backup::list_backups(&fs, &l, &a());
        let kinds: Vec<FileKind> = sets[0].files.iter().filter_map(|f| f.kind.single()).collect();
        assert_eq!(kinds, FileKind::ALL, "the push's set");
        let rep = crate::restore_to_game(&fs, &l, &a(), &sets[0], now() + chrono::Duration::minutes(1), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        assert_eq!(fs.get(&game_file(&l, &a(), FileKind::EntrySwapsAlt)).unwrap(), bytes("game", &a(), FileKind::EntrySwapsAlt));
        assert_eq!(fs.get(&game_file(&l, &a(), FileKind::Preferences2)).unwrap(), bytes("game", &a(), FileKind::Preferences2));
        assert_eq!(fs.get(&game_file(&l, &a(), FileKind::EntrySwaps)).unwrap(), bytes("game", &a(), FileKind::EntrySwaps), "in the set too");
    }

    /// A restore keeps the set it restored from, however old, through the prune of the
    /// same run.
    #[test]
    fn restore_keeps_its_own_set() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "old");
        let old = old_backups(&fs, &a(), 6);
        keep_last(&fs, &l, 5);
        let oldest = crate::backup::list_backups(&fs, &l, &a()).pop().unwrap();
        assert_eq!(norm(&oldest.files[0].path), old[0]);
        let rep = crate::restore_to_game(&fs, &l, &a(), &oldest, now(), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        assert!(fs.get(&old[0]).is_some(), "its own set stays");
        // The game's backup made it 7: the newest 5 stay, and that set, beyond them,
        // too; only the one between goes.
        assert_eq!(swaps_backups(&fs, &a()).len(), 6);
        assert!(!fs.paths().contains(&old[1]));
    }

    // The sync record (I1): `current/<key>/synced.txt`, and the warnings it gives.

    pub(crate) fn conflict(a: AccountId, kind: FileKind, side: Side) -> Conflict {
        Conflict { account: a, kind: kind.into(), side }
    }

    pub(crate) fn record_of(fs: &MemFs, l: &Layout, a: &AccountId) -> Option<String> {
        fs.get(&norm(&crate::synced::record_path(&crate::synced::SYNCED, l, a))).map(|b| String::from_utf8(b).unwrap())
    }

    /// `a`'s record line for `kind`: (game hash, copy hash or `-`).
    pub(crate) fn recorded(fs: &MemFs, l: &Layout, a: &AccountId, kind: FileKind) -> Option<(String, String)> {
        let text = record_of(fs, l, a)?;
        let line = text.lines().find(|x| x.starts_with(&format!("{} ", kind.file_name())))?;
        let parts: Vec<&str> = line.split(' ').collect();
        Some((parts[1].to_string(), parts[2].to_string()))
    }

    pub(crate) fn hex(b: &[u8]) -> String {
        format!("{:016x}", content_hash(b))
    }

    #[test]
    fn pull_then_game_edit_flags_a_copy() {
        let (fs, l) = seeded();
        assert_eq!(pull_all(&fs, &l, now()).unwrap().failures, 0);
        let prefs = game_file(&l, &a(), FileKind::Preferences2);
        // Played since: the game changed its preferences2.dat (only its name record, here).
        // b's differs from it only in the name, which a copy keeps: nothing is lost.
        fs.put(&prefs, &bytes("played", &a(), FileKind::Preferences2));
        assert!(copy_conflicts(&fs, &l, &b(), &[a()], Kind::ALL, &crate::Versions::default(), false).unwrap().conflicts.is_empty());
        // A ground item hidden in the game is.
        let mut played = osrs_formats::Prefs::parse(&bytes("played", &a(), FileKind::Preferences2)).unwrap();
        played.hidden_ground_items_mut().push("Played item".into());
        fs.put(&prefs, &played.to_bytes().unwrap());
        assert_eq!(copy_conflicts(&fs, &l, &b(), &[a()], Kind::ALL, &crate::Versions::default(), false).unwrap().conflicts, vec![conflict(a(), FileKind::Preferences2, Side::Game)]);
    }

    /// A copy of some kinds only (the Copy dialog's ticks) warns only about those: a file
    /// it won't write is never named.
    #[test]
    fn copy_conflicts_look_only_at_the_kinds_copied() {
        let (fs, l) = seeded();
        assert_eq!(pull_all(&fs, &l, now()).unwrap().failures, 0);
        let mut played = osrs_formats::Prefs::parse(&bytes("played", &a(), FileKind::Preferences2)).unwrap();
        played.hidden_ground_items_mut().push("Played item".into());
        fs.put(&game_file(&l, &a(), FileKind::Preferences2), &played.to_bytes().unwrap());
        let swaps = [FileKind::EntrySwaps.into(), FileKind::EntrySwapsAlt.into()];
        assert!(copy_conflicts(&fs, &l, &b(), &[a()], &swaps, &crate::Versions::default(), false).unwrap().conflicts.is_empty(), "preferences2.dat isn't copied");
        assert_eq!(copy_conflicts(&fs, &l, &b(), &[a()], &[FileKind::Preferences2.into()], &crate::Versions::default(), false).unwrap().conflicts, vec![conflict(a(), FileKind::Preferences2, Side::Game)]);
    }

    /// A copy's check compares with the source's game files, which the copy writes (its
    /// first step pulls them into the copy), not with the copy as it is: a source without
    /// a copy, or with a stale one, still gets its target's changes named.
    #[test]
    fn copy_conflicts_compare_with_the_sources_game_files() {
        let k = FileKind::EntrySwaps;
        let (fs, l) = seeded();
        // a synced once; b never was, so it has no copy.
        assert_eq!(pull_account(&fs, &l, &a(), now()).unwrap().failures, 0);
        assert!(fs.get(&cur_file(&l, &b(), k)).is_none());
        fs.put(&game_file(&l, &a(), k), b"1\nplayed\n");
        let want = vec![conflict(a(), k, Side::Game)];
        assert_eq!(copy_conflicts(&fs, &l, &b(), &[a()], Kind::ALL, &crate::Versions::default(), false).unwrap().conflicts, want);
        // A stale copy of b's that holds what a's game has now: b's game file is what goes.
        fs.put(&cur_file(&l, &b(), k), b"1\nplayed\n");
        assert_eq!(copy_conflicts(&fs, &l, &b(), &[a()], Kind::ALL, &crate::Versions::default(), false).unwrap().conflicts, want);
        // b's game file holding it too: nothing is lost.
        fs.put(&game_file(&l, &b(), k), b"1\nplayed\n");
        assert!(copy_conflicts(&fs, &l, &b(), &[a()], Kind::ALL, &crate::Versions::default(), false).unwrap().is_empty());
        // A damaged game file of b's is not pulled: its copy is what goes.
        fs.put(&game_file(&l, &b(), k), b"cut sh\n");
        assert!(copy_conflicts(&fs, &l, &b(), &[a()], Kind::ALL, &crate::Versions::default(), false).unwrap().is_empty(), "the copy holds a's bytes");
        fs.put(&cur_file(&l, &b(), k), &bytes("copy", &b(), k));
        assert_eq!(copy_conflicts(&fs, &l, &b(), &[a()], Kind::ALL, &crate::Versions::default(), false).unwrap().conflicts, want);
        // Without root nothing is checked.
        fs.set_root(false);
        assert_eq!(copy_conflicts(&fs, &l, &b(), &[a()], Kind::ALL, &crate::Versions::default(), false), Err(Refused::NoRoot));
    }

    /// Task 8 Minor 1: copied from the copy (`from_copy`, as the run decides), the check
    /// compares with the copy even when the source's game folder is there too: one
    /// source of truth with the push.
    #[test]
    fn copy_conflicts_take_the_runs_from_copy_flag() {
        let k = FileKind::EntrySwaps;
        let (fs, l) = seeded();
        assert_eq!(pull_all(&fs, &l, now()).unwrap().failures, 0);
        fs.put(&game_file(&l, &a(), k), b"1\nplayed\n");
        // b's game file holds a's new bytes, its copy doesn't: from the game, nothing is
        // lost; from the copy, a's change is.
        fs.put(&game_file(&l, &b(), k), b"1\nplayed\n");
        let ok = crate::Versions::default();
        assert!(copy_conflicts(&fs, &l, &b(), &[a()], Kind::ALL, &ok, false).unwrap().is_empty());
        assert_eq!(copy_conflicts(&fs, &l, &b(), &[a()], Kind::ALL, &ok, true).unwrap().conflicts, vec![conflict(a(), k, Side::Game)]);
    }

    /// A target the copy's push refuses as a whole (a name that can't be kept) gets
    /// nothing written, so the check names none of its files either; the other targets
    /// are still checked.
    #[test]
    fn copy_conflicts_skip_a_target_push_refuses() {
        let k = FileKind::EntrySwaps;
        let (fs, l) = seeded();
        assert_eq!(pull_all(&fs, &l, now()).unwrap().failures, 0);
        fs.put(&game_file(&l, &a(), k), b"1\nplayed\n");
        let want = vec![conflict(a(), k, Side::Game)];
        assert_eq!(copy_conflicts(&fs, &l, &b(), &[a()], Kind::ALL, &crate::Versions::default(), false).unwrap().conflicts, want);
        // Another account's preferences2.dat can't keep this account's name: its own
        // preferences2.dat is not in the known format.
        fs.put(&game_file(&l, &a(), FileKind::Preferences2), b"junk");
        assert!(push(&fs, &l, &PushSource::From(b()), &[a()], Kind::ALL, now() + chrono::Duration::minutes(1), &crate::Versions::default()).unwrap().op_failures() > 0);
        assert_eq!(fs.get(&game_file(&l, &a(), k)).unwrap(), b"1\nplayed\n", "refused: nothing written");
        assert!(copy_conflicts(&fs, &l, &b(), &[a()], Kind::ALL, &crate::Versions::default(), false).unwrap().is_empty());
        fs.put(&game_file(&l, &c(), k), b"1\nplayed\n");
        assert_eq!(copy_conflicts(&fs, &l, &b(), &[a(), c()], Kind::ALL, &crate::Versions::default(), false).unwrap().conflicts, vec![conflict(c(), k, Side::Game)]);
    }

    #[test]
    fn no_record_no_conflict() {
        let (fs, l) = seeded();
        // Game files that differ from the source's, but no sync was ever recorded.
        seed_current(&fs, &l, "cur");
        fs.put(&game_file(&l, &a(), FileKind::EntrySwaps), b"1\nplayed\n");
        assert!(copy_conflicts(&fs, &l, &b(), &[a(), c()], Kind::ALL, &crate::Versions::default(), false).unwrap().conflicts.is_empty());
        // The check writes nothing.
        assert_eq!(record_of(&fs, &l, &a()), None);
    }

    #[test]
    fn push_updates_record() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "cur");
        let rep = push(&fs, &l, &PushSource::Each, &[a()], Kind::ALL, now(), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        for k in FileKind::ALL {
            let h = hex(&bytes("cur", &a(), k));
            assert_eq!(recorded(&fs, &l, &a(), k), Some((h.clone(), h)), "{k:?}");
        }
        // The copy is edited again and pushed: its line follows.
        fs.put(&cur_file(&l, &a(), FileKind::EntrySwaps), b"1\nedited again\n");
        assert_eq!(push(&fs, &l, &PushSource::Each, &[a()], Kind::ALL, now() + chrono::Duration::minutes(1), &crate::Versions::default()).unwrap().failures, 0);
        // An unchanged file refreshes its line too.
        fs.put(&crate::synced::record_path(&crate::synced::SYNCED, &l, &a()).to_string_lossy().replace('\\', "/"), b"");
        let rep = push(&fs, &l, &PushSource::Each, &[a()], Kind::ALL, now() + chrono::Duration::minutes(2), &crate::Versions::default()).unwrap();
        assert!(rep.lines.iter().all(|x| x.text.starts_with("Unchanged")), "{:#?}", rep.lines);
        let h = hex(b"1\nedited again\n");
        assert_eq!(recorded(&fs, &l, &a(), FileKind::EntrySwaps), Some((h.clone(), h)));
        // Only the accounts pushed to get a record.
        assert_eq!(record_of(&fs, &l, &b()), None);
    }

    #[test]
    fn cross_account_push_updates_only_target_game_hash() {
        let (fs, l) = seeded();
        assert_eq!(pull_all(&fs, &l, now()).unwrap().failures, 0);
        let (before_a, before_b) = (record_of(&fs, &l, &a()).unwrap(), record_of(&fs, &l, &b()).unwrap());
        // b's copy is edited, then pushed to a.
        fs.put(&cur_file(&l, &b(), FileKind::EntrySwaps), b"1\nfrom b\n");
        let rep = push(&fs, &l, &PushSource::From(b()), &[a()], Kind::ALL, now() + chrono::Duration::minutes(1), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        for k in FileKind::ALL {
            let game = fs.get(&game_file(&l, &a(), k)).unwrap();
            let (g, copy) = recorded(&fs, &l, &a(), k).unwrap();
            assert_eq!(g, hex(&game), "{k:?}: a's game hash is what was pushed");
            assert_eq!(copy, hex(&bytes("game", &a(), k)), "{k:?}: a's copy hash is kept");
        }
        assert_ne!(record_of(&fs, &l, &a()).unwrap(), before_a);
        assert_eq!(record_of(&fs, &l, &b()).unwrap(), before_b, "the source's record is untouched");
        // A target without a line for a file gets the game hash and `-`: its copy's state
        // is not known.
        fs.mkdir(&norm(&l.current_copies(&pc_a())));
        let rep = push_pc(&fs, &l, &PushSource::From(b()), &[pc_a()], Kind::ALL, now() + chrono::Duration::minutes(2), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        let swaps = fs.get(&game_file(&l, &pc_a(), FileKind::EntrySwaps)).unwrap();
        assert_eq!(recorded(&fs, &l, &pc_a(), FileKind::EntrySwaps), Some((hex(&swaps), "-".into())));
        // A target without a copy folder gets no record, and no folder.
        fs.remove(&norm(&crate::synced::record_path(&crate::synced::SYNCED, &l, &c())));
        let mut no_copy = l.clone();
        no_copy.sync_dir = "/elsewhere/bankstander".into();
        let rep = push(&fs, &no_copy, &PushSource::From(b()), &[c()], Kind::ALL, now() + chrono::Duration::minutes(3), &crate::Versions::default()).unwrap();
        assert!(!rep.lines.iter().any(|x| x.text.contains("sync state")), "{:#?}", rep.lines);
        assert!(!fs.is_dir(&no_copy.current_copies(&c())).unwrap());
    }

    #[test]
    fn damaged_record_is_kept_and_reported() {
        let (fs, l) = seeded();
        assert_eq!(pull_all(&fs, &l, now()).unwrap().failures, 0);
        let record = norm(&crate::synced::record_path(&crate::synced::SYNCED, &l, &a()));
        fs.put(&game_file(&l, &a(), FileKind::EntrySwaps), b"1\nplayed\n");
        assert!(!copy_conflicts(&fs, &l, &b(), &[a()], Kind::ALL, &crate::Versions::default(), false).unwrap().conflicts.is_empty(), "a good record warns");
        for junk in [&b"entryswaps.dat 12 34\n"[..], b"garbage", &[0xff, 0x00]] {
            fs.put(&record, junk);
            assert!(copy_conflicts(&fs, &l, &b(), &[a()], Kind::ALL, &crate::Versions::default(), false).unwrap().conflicts.is_empty(), "{junk:?}");
        }
        // Unreadable counts as none too.
        fs.fail_reads_under(&record);
        assert!(copy_conflicts(&fs, &l, &b(), &[a()], Kind::ALL, &crate::Versions::default(), false).unwrap().conflicts.is_empty());
        // SC-3: the first run that records moves it aside, once, as synced.txt.damaged
        // (its lines may still be read by hand), starts a fresh record with its own lines
        // and says so in one line that doesn't fail the run; the next run has no word to say.
        let (fs, l) = seeded();
        seed_current(&fs, &l, "cur");
        let record = norm(&crate::synced::record_path(&crate::synced::SYNCED, &l, &a()));
        let aside = format!("{record}.damaged");
        fs.put(&record, b"garbage");
        let pushed = push(&fs, &l, &PushSource::Each, &[a()], Kind::ALL, now(), &crate::Versions::default()).unwrap();
        assert_eq!((pushed.failures, pushed.record_failures), (1, 1), "{:#?}", pushed.lines);
        let said = fail_texts(&pushed);
        assert!(said.iter().any(|t| t.ends_with("synced.txt was damaged: moved aside as synced.txt.damaged; a new record is started")), "{said:#?}");
        assert_eq!(fs.get(&aside).unwrap(), b"garbage", "kept aside");
        assert!(crate::synced::read_strict(&fs, &crate::synced::SYNCED, &l, &a()).is_ok_and(|r| !r.is_empty()), "a fresh record with this run's lines");
        assert_eq!(fs.get(&game_file(&l, &a(), FileKind::EntrySwaps)).unwrap(), bytes("cur", &a(), FileKind::EntrySwaps), "the files went");
        let pulled = pull_all(&fs, &l, now()).unwrap();
        assert_eq!(pulled.failures, 0, "said once: {:#?}", pulled.lines);
        // Damaged again later: the older copy aside is replaced by the newer.
        fs.put(&record, b"junk 2");
        let pulled = pull_all(&fs, &l, now()).unwrap();
        assert_eq!(pulled.record_failures, 1, "{:#?}", pulled.lines);
        assert_eq!(fs.get(&aside).unwrap(), b"junk 2");
        // One that can't be moved aside stays as it is, and says so.
        fs.put(&record, b"junk 3");
        fs.fail_writes_under(&aside);
        let pulled = pull_all(&fs, &l, now()).unwrap();
        assert!(fail_texts(&pulled).iter().any(|t| t.contains("synced.txt can't be read and could not be moved aside")), "{:#?}", pulled.lines);
        assert_eq!(fs.get(&record).unwrap(), b"junk 3");
    }

    /// A record naming a file synced.txt doesn't know (another file, or one in a folder)
    /// is damaged: it warns of nothing, and the next run that records moves it aside byte
    /// for byte and starts a fresh one with only the game files' lines.
    #[test]
    fn a_record_naming_another_file_is_damaged_and_moved_aside_unchanged() {
        for other in ["other.dat", "Tst/x.json"] {
            let (fs, l) = seeded();
            assert_eq!(pull_all(&fs, &l, now()).unwrap().failures, 0);
            let record = norm(&crate::synced::record_path(&crate::synced::SYNCED, &l, &a()));
            let good = fs.get(&record).unwrap();
            let damaged = [good.as_slice(), format!("{other} 0000000000000abc 0000000000000abc\n").as_bytes()].concat();
            fs.put(&record, &damaged);
            fs.put(&game_file(&l, &a(), FileKind::EntrySwaps), b"1\nplayed\n");
            assert!(copy_conflicts(&fs, &l, &b(), &[a()], Kind::ALL, &crate::Versions::default(), false).unwrap().conflicts.is_empty(), "{other}: no warning");
            let pulled = pull_all(&fs, &l, now()).unwrap();
            assert_eq!(pulled.record_failures, 1, "{other}: {:#?}", pulled.lines);
            assert_eq!(fs.get(&format!("{record}.damaged")).unwrap(), damaged, "{other}: moved aside unchanged");
            let fresh = String::from_utf8(fs.get(&record).unwrap()).unwrap();
            assert!(!fresh.contains(other) && fresh.lines().count() == 3, "{other}: {fresh}");
        }
    }

    // The Highlights record: `current/<key>/synced-highlights.txt`, beside `synced.txt`.

    fn hl(name: &str) -> RelName {
        RelName::new(&format!("Highlights/{name}")).unwrap()
    }

    fn hl_record_of(fs: &MemFs, l: &Layout, a: &AccountId) -> Option<String> {
        fs.get(&norm(&crate::synced::record_path(&crate::synced::SYNCED_HIGHLIGHTS, l, a))).map(|b| String::from_utf8(b).unwrap())
    }

    fn hl_copy(l: &Layout, a: &AccountId, name: &str) -> String {
        norm(&l.current_rel(a, &hl(name)))
    }

    /// A record line as the record file holds it.
    fn line(name: &str, game: u64, copy: Option<u64>) -> String {
        format!("{name} {game:016x} {}\n", copy.map_or_else(|| "-".to_string(), |c| format!("{c:016x}")))
    }

    // ---- Saving Highlights edits (Task 5.4) ----

    const HL_GROUPS: &[u8] = br#"{"6":["2|Testwick Clerk|Talk-to||||||||"]}"#;
    const HL_REGION: &[u8] = br#"{"6":["0,3,5","1,10,0"]}"#;
    const HL_GROUPS_NEW: &[u8] = br#"{"6":["2|Testwick Clerk|Talk-to||||||||","2|Testmoor Elf|||||||||"]}"#;

    /// The path of a `Counting` log line `x` of method `what`, as `norm` gives it.
    fn logged(x: &str, what: &str) -> Option<String> {
        let rest = x.strip_prefix(what)?.strip_prefix(' ')?;
        Some(norm(Path::new(&rest.trim_matches('"').replace("\\\\", "/"))))
    }

    /// The paths of a batch logged by `Counting` (`write_many ["a", "b"]`), as `logged`.
    fn logged_many(x: &str, what: &str) -> Vec<String> {
        let Some(rest) = x.strip_prefix(what).and_then(|r| r.strip_prefix(" [")).and_then(|r| r.strip_suffix(']')) else { return Vec::new() };
        rest.split("\", \"").map(|p| norm(Path::new(&p.trim_matches('"').replace("\\\\", "/")))).collect()
    }

    /// `a`'s game Highlights file `name`.
    fn game_hl_path(l: &Layout, acct: &AccountId, name: &str) -> String {
        norm(&hl(name).path_in(&acct.base(l).unwrap()))
    }

    /// The seeded accounts, `a` with two Highlights files, pulled (copies and records).
    fn seeded_hl() -> (MemFs, Layout) {
        let (fs, l) = seeded();
        fs.put(&game_hl_path(&l, &a(), "groups_hl.json"), HL_GROUPS);
        fs.put(&game_hl_path(&l, &a(), "50_50_thl.json"), HL_REGION);
        assert_eq!(pull_all(&fs, &l, now()).unwrap().failures, 0);
        (fs, l)
    }

    /// A save of one edited Highlights file writes that file alone (and its copy): the
    /// other Highlights file and the three files are left as they are; one holding the
    /// same lines in another order is "Unchanged", not written.
    #[test]
    fn save_writes_only_touched_files() {
        let (fs, l) = seeded_hl();
        let before = snapshot(&fs);
        let later = now() + chrono::Duration::minutes(1);
        let rep = save_profile(&fs, &l, &SaveTarget::Game(a()), &[], &[(hl("groups_hl.json"), HL_GROUPS_NEW.to_vec())], later, &Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        assert_eq!(fs.get(&game_hl_path(&l, &a(), "groups_hl.json")).unwrap(), HL_GROUPS_NEW);
        assert_eq!(fs.get(&hl_copy(&l, &a(), "groups_hl.json")).unwrap(), HL_GROUPS_NEW, "its copy brought in line");
        let backups = backups(&a());
        let changed: Vec<String> = snapshot(&fs)
            .into_iter()
            .filter(|(p, d)| !before.contains(&(p.clone(), d.clone())) && !p.starts_with(&backups) && !p.ends_with("synced-highlights.txt"))
            .map(|(p, _)| p)
            .collect();
        assert_eq!(changed, [game_hl_path(&l, &a(), "groups_hl.json"), hl_copy(&l, &a(), "groups_hl.json")].iter().cloned().collect::<std::collections::BTreeSet<_>>().into_iter().collect::<Vec<_>>(), "only the touched file and its copy");
        let to: Vec<String> = rep.lines.iter().filter_map(|x| match &x.subject {
            Some(Subject::Copied { to: End::Game { name, .. }, .. }) => Some(name.to_string()),
            _ => None,
        }).collect();
        assert_eq!(to, ["Highlights/groups_hl.json"]);
        // The same lines in another order: unchanged, nothing written.
        let before = snapshot(&fs);
        let reordered = br#"{"6":["2|Testmoor Elf|||||||||","2|Testwick Clerk|Talk-to||||||||"]}"#.to_vec();
        let rep = save_profile(&fs, &l, &SaveTarget::Game(a()), &[], &[(hl("groups_hl.json"), reordered)], later + chrono::Duration::minutes(1), &Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        assert!(rep.lines.iter().any(|x| x.text == "Unchanged: Highlights/groups_hl.json"), "{:#?}", rep.lines);
        assert_eq!(snapshot(&fs), before, "nothing written, nothing backed up");
    }

    /// Every game file of the account, the Highlights set whole, is backed up as one set
    /// before the first Highlights write.
    #[test]
    fn snapshot_before_any_highlight_write() {
        let (fs, l) = seeded_hl();
        let counted = crate::fs::counting::Counting::new(fs);
        let fs = &counted.inner;
        let later = now() + chrono::Duration::minutes(1);
        let rep = save_profile(&counted, &l, &SaveTarget::Game(a()), &[], &[(hl("groups_hl.json"), HL_GROUPS_NEW.to_vec())], later, &Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        let log = counted.log();
        let game_write = log.iter().position(|x| logged(x, "write").as_deref() == Some(game_hl_path(&l, &a(), "groups_hl.json").as_str())).unwrap_or_else(|| panic!("{log:#?}"));
        let backup_dir = norm(&l.backup_dir_for(&a()));
        let last_backup = log.iter().rposition(|x| logged_many(x, "write_many").iter().any(|p| p.starts_with(&backup_dir))).expect("a backup written");
        assert!(last_backup < game_write, "every backup before the write: {log:#?}");
        let set = &crate::backup::list_backups(fs, &l, &a())[0];
        let names: Vec<String> = set.files.iter().map(|f| f.name.to_string()).collect();
        assert_eq!(names, ["entryswaps.dat", "entryswapsalt.dat", "preferences2.dat", "Highlights/50_50_thl.json", "Highlights/groups_hl.json"]);
        assert!(set.recorded.contains(&Kind::Highlights), "the Highlights set whole");
        let held = set.files.iter().find(|f| f.name == hl("groups_hl.json")).unwrap();
        assert_eq!(fs.get(&norm(&held.path)).unwrap(), HL_GROUPS, "as it was before the save");
        // The backup failing: nothing written.
        let (fs, l) = seeded_hl();
        fs.fail_writes_under(&backups(&a()));
        let rep = save_profile(&fs, &l, &SaveTarget::Game(a()), &[], &[(hl("groups_hl.json"), HL_GROUPS_NEW.to_vec())], later, &Versions::default()).unwrap();
        assert!(rep.op_failures() > 0, "{:#?}", rep.lines);
        assert_eq!(fs.get(&game_hl_path(&l, &a(), "groups_hl.json")).unwrap(), HL_GROUPS, "not written without its backup");
    }

    /// While the game runs (or without root) a Highlights save writes nothing anywhere: the
    /// game target, and a PC client account folder opened as a folder.
    #[test]
    fn refused_while_game_runs_nothing_written() {
        let (fs, l) = seeded_hl();
        fs.put(&game_hl_path(&l, &pc_a(), "groups_hl.json"), HL_GROUPS);
        fs.set_running(true);
        let before = snapshot(&fs);
        let hl_files = [(hl("groups_hl.json"), HL_GROUPS_NEW.to_vec())];
        assert_eq!(save_profile(&fs, &l, &SaveTarget::Game(a()), &[], &hl_files, now(), &Versions::default()), Err(Refused::GameRunning));
        let pc = SaveTarget::Folder { dir: pc_a().base(&l).unwrap(), backup_dir: l.backup_dir_for(&pc_a()) };
        assert_eq!(save_profile(&fs, &l, &pc, &[], &hl_files, now(), &Versions::default()), Err(Refused::GameRunning));
        fs.set_running(false);
        fs.set_root(false);
        assert_eq!(save_profile(&fs, &l, &SaveTarget::Game(a()), &[], &hl_files, now(), &Versions::default()), Err(Refused::NoRoot));
        assert_eq!(snapshot(&fs), before, "nothing written, nothing backed up");
    }

    /// A Highlights save gives its file its line in `synced-highlights.txt` (game and copy
    /// hold the saved bytes); `synced.txt` stays byte for byte.
    #[test]
    fn synced_highlights_line_written_synced_txt_untouched() {
        let (fs, l) = seeded_hl();
        let synced = fs.get(&norm(&crate::synced::record_path(&crate::synced::SYNCED, &l, &a()))).unwrap();
        let later = now() + chrono::Duration::minutes(1);
        let rep = save_profile(&fs, &l, &SaveTarget::Game(a()), &[], &[(hl("groups_hl.json"), HL_GROUPS_NEW.to_vec())], later, &Versions::default()).unwrap();
        assert_eq!((rep.failures, rep.record_failures), (0, 0), "{:#?}", rep.lines);
        assert_eq!(fs.get(&norm(&crate::synced::record_path(&crate::synced::SYNCED, &l, &a()))).unwrap(), synced, "synced.txt byte for byte");
        let h = sync_hash(&hl("groups_hl.json"), HL_GROUPS_NEW);
        let record = hl_record_of(&fs, &l, &a()).unwrap();
        assert!(record.contains(&line("Highlights/groups_hl.json", h, Some(h))), "{record}");
        let region = sync_hash(&hl("50_50_thl.json"), HL_REGION);
        assert!(record.contains(&line("Highlights/50_50_thl.json", region, Some(region))), "the other file's line as it was: {record}");
    }

    /// A file of a region the game has no file for is made; a game without `Highlights/`
    /// gets it made as the game would (`create_game_dir`), after the snapshot.
    #[test]
    fn new_region_uses_create_game_dir() {
        let (fs, l) = seeded();
        assert_eq!(pull_all(&fs, &l, now()).unwrap().failures, 0);
        let counted = crate::fs::counting::Counting::new(fs);
        let fs = &counted.inner;
        let later = now() + chrono::Duration::minutes(1);
        let region = br#"{"6":["0,54,18"]}"#.to_vec();
        let rep = save_profile(&counted, &l, &SaveTarget::Game(a()), &[], &[(hl("45_51_thl.json"), region.clone())], later, &Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        assert_eq!(fs.get(&game_hl_path(&l, &a(), "45_51_thl.json")).unwrap(), region);
        let dir = format!("{}/Highlights", norm(&a().base(&l).unwrap()));
        let log = counted.log();
        let made = log.iter().position(|x| x.starts_with("create_game_dir") && x.contains("Highlights")).unwrap_or_else(|| panic!("made with create_game_dir: {log:#?}"));
        assert!(!log.iter().any(|x| logged(x, "create_dir_all").as_deref() == Some(dir.as_str())), "never create_dir_all in the game: {log:#?}");
        let backup_dir = norm(&l.backup_dir_for(&a()));
        let snap = log.iter().position(|x| logged_many(x, "write_many").iter().any(|p| p.starts_with(&backup_dir))).expect("the snapshot");
        assert!(snap < made, "after the snapshot: {log:#?}");
        assert_eq!(fs.get(&hl_copy(&l, &a(), "45_51_thl.json")).unwrap(), region, "its copy too");
        // With `Highlights/` there, a new region file needs no folder made.
        counted.reset();
        let rep = save_profile(&counted, &l, &SaveTarget::Game(a()), &[], &[(hl("50_50_thl.json"), HL_REGION.to_vec())], later + chrono::Duration::minutes(1), &Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        assert_eq!(counted.of("create_game_dir"), 0);
    }

    /// A save into an opened folder that writes one Highlights file backs up the folder's
    /// whole Highlights set with it (a restore of the set, exact for the kind, gives back
    /// every file); a folder without `Highlights/` gets it made (as the game would in a
    /// PC client account folder); the sync records are left alone.
    #[test]
    fn folder_save_backs_up_whole_set() {
        let (fs, l) = seeded_hl();
        let target = SaveTarget::current(&l, &a());
        let SaveTarget::Folder { dir, backup_dir } = target.clone() else { panic!() };
        fs.put(&norm(&dir.join("Highlights").join("a.hl")), b"older form");
        let records = (hl_record_of(&fs, &l, &a()), record_of(&fs, &l, &a()));
        let later = now() + chrono::Duration::minutes(1);
        let rep = save_profile(&fs, &l, &target, &[], &[(hl("groups_hl.json"), HL_GROUPS_NEW.to_vec())], later, &Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        assert_eq!(fs.get(&hl_copy(&l, &a(), "groups_hl.json")).unwrap(), HL_GROUPS_NEW);
        assert_eq!(backup_dir, l.backup_dir_for(&a()));
        let sets = crate::backup::list_backups(&fs, &l, &a());
        let newest = sets.iter().find(|s| s.at == later).expect("the save's set");
        let names: Vec<String> = newest.files.iter().map(|f| f.name.to_string()).collect();
        assert_eq!(names, ["Highlights/50_50_thl.json", "Highlights/a.hl", "Highlights/groups_hl.json"], "the whole set, the three files not written");
        assert!(newest.recorded.contains(&Kind::Highlights));
        let held = newest.files.iter().find(|f| f.name == hl("groups_hl.json")).unwrap();
        assert_eq!(fs.get(&norm(&held.path)).unwrap(), HL_GROUPS);
        assert_eq!((hl_record_of(&fs, &l, &a()), record_of(&fs, &l, &a())), records, "a folder save leaves the records alone");
        let to: Vec<String> = rep.lines.iter().filter_map(|x| match &x.subject {
            Some(Subject::Copied { from: End::Edited(n), to: End::File(_) } | Subject::Created { from: End::Edited(n), to: End::File(_) }) => Some(n.clone()),
            _ => None,
        }).collect();
        assert_eq!(to, ["Highlights/groups_hl.json"]);
        // A folder with no `Highlights/`: made (no game rules: create_dir_all), nothing of
        // it backed up.
        fs.mkdir("/out");
        fs.put("/out/entryswaps.dat", b"1\nold\n");
        let out = SaveTarget::Folder { dir: PathBuf::from("/out"), backup_dir: PathBuf::from("/bk") };
        let counted = crate::fs::counting::Counting::new(fs);
        let fs = &counted.inner;
        let rep = save_profile(&counted, &l, &out, &[], &[(hl("groups_hl.json"), HL_GROUPS_NEW.to_vec())], later, &Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        assert_eq!(fs.get("/out/Highlights/groups_hl.json").unwrap(), HL_GROUPS_NEW);
        let log = counted.log();
        assert!(log.iter().any(|x| logged(x, "create_dir_all").as_deref() == Some("/out/Highlights")), "{log:#?}");
        assert_eq!(counted.of("create_game_dir"), 0);
        // Backed up as having none: a restore of the set takes out what the save made.
        let sets = crate::backup::grouped(Path::new("/bk"), fs.list_set_tree(Path::new("/bk"), &crate::backup::subfolders(&crate::backup::catalog())).unwrap());
        let set = sets.first().expect("a set");
        assert!(set.recorded.contains(&Kind::Highlights) && set.files.is_empty(), "{set:#?}");
        // Saving again with it there: its file backed up as usual.
        counted.reset();
        let rep = save_profile(&counted, &l, &out, &[], &[(hl("groups_hl.json"), HL_GROUPS.to_vec())], later + chrono::Duration::minutes(1), &Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        let sets = crate::backup::grouped(Path::new("/bk"), fs.list_set_tree(Path::new("/bk"), &crate::backup::subfolders(&crate::backup::catalog())).unwrap());
        assert_eq!(sets[0].files.iter().map(|f| f.name.to_string()).collect::<Vec<_>>(), ["Highlights/groups_hl.json"]);
        // A PC client account folder opened as a folder: made as the game would.
        let pc = SaveTarget::Folder { dir: pc_a().base(&l).unwrap(), backup_dir: l.backup_dir_for(&pc_a()) };
        counted.reset();
        let rep = save_profile(&counted, &l, &pc, &[], &[(hl("groups_hl.json"), HL_GROUPS_NEW.to_vec())], later, &Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        assert_eq!(fs.get(&game_hl_path(&l, &pc_a(), "groups_hl.json")).unwrap(), HL_GROUPS_NEW);
        assert_eq!(counted.of("create_game_dir"), 1);
        // A Highlights folder that can't be read: nothing written (it can't be backed up).
        fs.fail_reads_under(&norm(&dir.join("Highlights").join("a.hl")));
        let before = snapshot(fs);
        let rep = save_profile(fs, &l, &target, &[(FileKind::EntrySwaps, b"1\nnew\n".to_vec())], &[(hl("groups_hl.json"), HL_GROUPS.to_vec())], later + chrono::Duration::minutes(2), &Versions::default()).unwrap();
        assert!(rep.op_failures() > 0, "{:#?}", rep.lines);
        fs.clear_failures();
        assert_eq!(snapshot(fs), before, "nothing written");
    }

    /// `synced.txt` keeps the three game files' lines only, byte for byte as before, so an
    /// older version still reads it; a Highlights file's line goes to its own record.
    #[test]
    fn synced_txt_never_gets_a_highlights_line() {
        let (fs, l) = seeded();
        assert_eq!(pull_all(&fs, &l, now()).unwrap().failures, 0);
        let before = record_of(&fs, &l, &a()).unwrap();
        let mut rep = Report::default();
        record_synced(&fs, &l, &a(), &[(hl("groups_hl.json"), 1, Some(1)), (hl("50_50_thl.json"), 2, None)], &[], &mut rep);
        assert_eq!(rep.record_failures, 0, "{:#?}", rep.lines);
        assert_eq!(record_of(&fs, &l, &a()).unwrap(), before, "synced.txt as it was");
        assert_eq!(hl_record_of(&fs, &l, &a()).unwrap(), format!("{}{}", line("Highlights/50_50_thl.json", 2, None), line("Highlights/groups_hl.json", 1, Some(1))));
        // Both kinds in one run: each file its own lines.
        record_synced(&fs, &l, &a(), &[(hl("groups_hl.json"), 3, Some(3)), (RelName::of(FileKind::EntrySwaps), 4, Some(4))], &[], &mut rep);
        let synced = record_of(&fs, &l, &a()).unwrap();
        assert!(synced.lines().count() == 3 && synced.starts_with(&line("entryswaps.dat", 4, Some(4))) && !synced.contains("Highlights"), "{synced}");
        assert!(crate::synced::parse(&crate::synced::SYNCED, synced.as_bytes()).is_some(), "as an older version reads it");
        assert!(hl_record_of(&fs, &l, &a()).unwrap().contains(&line("Highlights/groups_hl.json", 3, Some(3))));
    }

    /// One record that can't be written (or read) never keeps the other from being
    /// written; each failure is its own line.
    #[test]
    fn one_record_failing_keeps_the_other() {
        let done = [(hl("groups_hl.json"), 1, Some(1)), (RelName::of(FileKind::EntrySwaps), 2, Some(2))];
        for (blocked, written) in [(&crate::synced::SYNCED, &crate::synced::SYNCED_HIGHLIGHTS), (&crate::synced::SYNCED_HIGHLIGHTS, &crate::synced::SYNCED)] {
            for how in ["write", "read"] {
                let (fs, l) = seeded();
                seed_current(&fs, &l, "copy");
                let path = norm(&crate::synced::record_path(blocked, &l, &a()));
                if how == "write" {
                    fs.fail_writes_under(&path);
                } else {
                    fs.put(&path, b"");
                    fs.fail_reads_under(&path);
                }
                let mut rep = Report::default();
                record_synced(&fs, &l, &a(), &done, &[], &mut rep);
                assert_eq!(rep.record_failures, 1, "{} {how}: {:#?}", blocked.name, rep.lines);
                let text = &rep.lines.last().unwrap().text;
                let want = if blocked.name == "synced.txt" { format!("Could not record the sync state of {}: ", a().key()) } else { format!("Could not record the Highlights sync state of {}: ", a().key()) };
                assert!(text.starts_with(&want), "{} {how}: {text}", blocked.name);
                let other = fs.get(&norm(&crate::synced::record_path(written, &l, &a()))).map(|b| String::from_utf8(b).unwrap());
                assert_eq!(other.as_deref().map(|t| t.lines().count()), Some(1), "{} {how}: the other written", blocked.name);
            }
        }
        // A damaged Highlights record is moved aside and started afresh; synced.txt is
        // untouched by it.
        let (fs, l) = seeded();
        seed_current(&fs, &l, "copy");
        let path = norm(&crate::synced::record_path(&crate::synced::SYNCED_HIGHLIGHTS, &l, &a()));
        fs.put(&path, b"entryswaps.dat 0000000000000001 -\n");
        let mut rep = Report::default();
        record_synced(&fs, &l, &a(), &done, &[], &mut rep);
        assert_eq!(rep.record_failures, 1, "{:#?}", rep.lines);
        assert_eq!(fs.get(&format!("{path}.damaged")).unwrap(), b"entryswaps.dat 0000000000000001 -\n");
        assert_eq!(hl_record_of(&fs, &l, &a()).unwrap(), line("Highlights/groups_hl.json", 1, Some(1)));
        assert_eq!(record_of(&fs, &l, &a()).unwrap(), line("entryswaps.dat", 2, Some(2)));
    }

    /// A file whose copy the run removed (`gone`) loses its line; every other line stays
    /// as it was but for this run's files (a copy hash not known kept from the line it
    /// had); the other record keeps its lines.
    #[test]
    fn removed_copies_lose_their_lines() {
        let (fs, l) = seeded();
        assert_eq!(pull_all(&fs, &l, now()).unwrap().failures, 0);
        let synced = record_of(&fs, &l, &a()).unwrap();
        let mut rep = Report::default();
        let all = [(hl("groups_hl.json"), 1, Some(1)), (hl("50_50_thl.json"), 2, Some(2)), (hl("51_51_thl.json"), 3, Some(3))];
        record_synced(&fs, &l, &a(), &all, &[], &mut rep);
        assert_eq!(hl_record_of(&fs, &l, &a()).unwrap().lines().count(), 3);
        record_synced(&fs, &l, &a(), &[(hl("groups_hl.json"), 9, None)], &[hl("51_51_thl.json")], &mut rep);
        assert_eq!(hl_record_of(&fs, &l, &a()).unwrap(), format!("{}{}", line("Highlights/50_50_thl.json", 2, Some(2)), line("Highlights/groups_hl.json", 9, Some(1))));
        // Every copy removed: the record is left with no line (an empty file).
        record_synced(&fs, &l, &a(), &[], &[hl("groups_hl.json"), hl("50_50_thl.json")], &mut rep);
        assert_eq!(hl_record_of(&fs, &l, &a()).as_deref(), Some(""));
        assert_eq!(rep.record_failures, 0, "{:#?}", rep.lines);
        assert_eq!(record_of(&fs, &l, &a()).unwrap(), synced, "synced.txt untouched throughout");
        // A one-file kind's removed copy loses its line alone.
        record_synced(&fs, &l, &a(), &[], &[RelName::of(FileKind::EntrySwapsAlt)], &mut rep);
        let now_synced = record_of(&fs, &l, &a()).unwrap();
        assert!(now_synced.lines().count() == 2 && !now_synced.contains("entryswapsalt.dat"), "{now_synced}");
    }

    /// A Copy from another account writes the target's game files only: the lines of the
    /// target's copy files it neither wrote nor removed (its source lacking them) keep
    /// their copy hashes, so an edited copy file is still told as edited afterwards.
    #[test]
    fn cross_account_copy_keeps_lines_of_copies_not_written() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "copy");
        let (groups, x) = (hl("groups_hl.json"), hl("51_51_thl.json"));
        fs.put(&hl_copy(&l, &b(), "51_51_thl.json"), br#"{"6":["0,1,1"]}"#);
        let mut rep = Report::default();
        record_synced(&fs, &l, &b(), &[(groups.clone(), 1, Some(1)), (x.clone(), 2, Some(crate::synced::sync_hash(&x, br#"{"6":["0,1,1"]}"#)))], &[], &mut rep);
        // B's copy of the region file is then edited by hand.
        fs.put(&hl_copy(&l, &b(), "51_51_thl.json"), br#"{"6":["0,1,1","0,2,2"]}"#);
        // A Copy A -> B: A has groups_hl.json only; B's game file of the region goes, its
        // copy is not touched, so no copy is named gone.
        record_synced(&fs, &l, &b(), &[(groups.clone(), 7, None)], &[], &mut rep);
        let text = hl_record_of(&fs, &l, &b()).unwrap();
        assert!(text.contains(&line("Highlights/groups_hl.json", 7, Some(1))), "{text}");
        assert!(text.contains(&format!("Highlights/51_51_thl.json {:016x} ", 2)), "the region file's line kept: {text}");
        let dir = l.backup_dir_for(&b());
        let mut edits = CopyEdits::of(&fs, &l, &b(), &dir, &[], &[Kind::Highlights], Origin::CopyFrom(b()));
        assert!(matches!(edits.before(&fs, &x, &l.current_rel(&b(), &x)), Some(Before::Edits(_))), "B's edited copy still told");
        assert_eq!(rep.record_failures, 0, "{:#?}", rep.lines);
    }

    /// The records of the kinds an operation writes are read whatever files it names (a
    /// pull from a game with no Highlights files still knows the copy's), and a file whose
    /// record was never read counts as edited: an unknown state is backed up.
    #[test]
    fn records_of_the_kinds_written_are_read() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "copy");
        let x = hl("51_51_thl.json");
        fs.put(&hl_copy(&l, &a(), "51_51_thl.json"), br#"{"6":["0,1,1"]}"#);
        let mut rep = Report::default();
        record_synced(&fs, &l, &a(), &[(x.clone(), 2, Some(3))], &[], &mut rep);
        let es = RelName::of(FileKind::EntrySwaps);
        let dir = l.backup_dir_for(&a());
        let edits = CopyEdits::of(&fs, &l, &a(), &dir, std::slice::from_ref(&es), &[FileKind::EntrySwaps.into(), Kind::Highlights], Origin::CopyFrom(a()));
        assert!(edits.records.iter().any(|(n, r)| *n == "synced-highlights.txt" && r.is_some()), "read with no Highlights name");
        let want = vec![(x.clone(), br#"{"6":["0,1,1"]}"#.to_vec())];
        assert_eq!(edits.to_back_up(&fs, &mut rep), Some(want), "the edited copy of the kind written goes into the set");
        // The Highlights record never read: its files count as edited.
        let edits = CopyEdits::of(&fs, &l, &a(), &dir, std::slice::from_ref(&es), &[FileKind::EntrySwaps.into()], Origin::CopyFrom(a()));
        assert!(!edits.records.iter().any(|(n, _)| *n == "synced-highlights.txt"), "today's kinds read synced.txt only");
        assert!(edits.edited_bytes(&x, br#"{"6":["0,1,1"]}"#));
        assert!(!edits.edited_bytes(&es, &bytes("copy", &a(), FileKind::EntrySwaps)), "synced.txt read: no line, the app's own");
    }

    /// A record file this run has nothing for is never made, nor written: an empty part
    /// makes no file.
    #[test]
    fn empty_part_writes_no_file() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "copy");
        let mut rep = Report::default();
        record_synced(&fs, &l, &a(), &[(RelName::of(FileKind::EntrySwaps), 1, Some(1))], &[], &mut rep);
        assert!(record_of(&fs, &l, &a()).is_some());
        assert_eq!(hl_record_of(&fs, &l, &a()), None, "no Highlights record made");
        record_synced(&fs, &l, &b(), &[(hl("groups_hl.json"), 1, Some(1))], &[], &mut rep);
        assert_eq!(record_of(&fs, &l, &b()), None, "no synced.txt made");
        assert!(hl_record_of(&fs, &l, &b()).is_some());
        // A copy gone with no record there: none made.
        record_synced(&fs, &l, &c(), &[], &[hl("groups_hl.json")], &mut rep);
        assert_eq!(hl_record_of(&fs, &l, &c()), None);
        assert_eq!(record_of(&fs, &l, &c()), None);
        // A record whose lines don't change isn't written again.
        let blocked = norm(&crate::synced::record_path(&crate::synced::SYNCED_HIGHLIGHTS, &l, &a()));
        fs.put(&blocked, line("Highlights/notes.json", 1, None).as_bytes());
        record_synced(&fs, &l, &a(), &[(RelName::of(FileKind::Preferences2), 2, Some(2))], &[RelName::of(FileKind::EntrySwapsAlt)], &mut rep);
        fs.fail_writes_under(&blocked);
        record_synced(&fs, &l, &a(), &[], &[], &mut rep);
        record_synced(&fs, &l, &a(), &[(RelName::of(FileKind::EntrySwaps), 3, Some(3))], &[], &mut rep);
        assert_eq!(rep.record_failures, 0, "{:#?}", rep.lines);
        assert_eq!(hl_record_of(&fs, &l, &a()).unwrap(), line("Highlights/notes.json", 1, None));
    }

    /// Both records count in the copy checks, whichever order kind and name give their
    /// files: a Highlights file's line is found in its own record, a game file's in
    /// `synced.txt`, and an edited copy of either is told.
    #[test]
    fn records_merge_in_checks_when_kind_and_name_order_disagree() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "copy");
        let es = RelName::of(FileKind::EntrySwaps);
        let groups = hl("groups_hl.json");
        fs.put(&hl_copy(&l, &a(), "groups_hl.json"), br#"{"6":["2|Man|Talk-to"]}"#);
        let es_copy = bytes("copy", &a(), FileKind::EntrySwaps);
        // Name order puts Highlights first, kind order last.
        let done = [(groups.clone(), 7, Some(crate::synced::sync_hash(&groups, br#"{"6": ["2|Man|Talk-to"]}"#))), (es.clone(), 8, Some(content_hash(&es_copy)))];
        let mut rep = Report::default();
        record_synced(&fs, &l, &a(), &done, &[], &mut rep);
        let dir = l.backup_dir_for(&a());
        let mut edits = CopyEdits::of(&fs, &l, &a(), &dir, &[groups.clone(), es.clone()], &[], Origin::CopyFrom(a()));
        assert!(matches!(edits.before(&fs, &groups, &l.current_rel(&a(), &groups)), Some(Before::Nothing)), "a reordered copy is no edit");
        assert!(matches!(edits.before(&fs, &es, &l.current_rel(&a(), &es)), Some(Before::Nothing)));
        fs.put(&cur_file(&l, &a(), FileKind::EntrySwaps), b"1\nedited\n");
        fs.put(&hl_copy(&l, &a(), "groups_hl.json"), br#"{"6":["2|Man|Attack"]}"#);
        let mut edits = CopyEdits::of(&fs, &l, &a(), &dir, &[groups.clone(), es.clone()], &[], Origin::CopyFrom(a()));
        assert!(matches!(edits.before(&fs, &es, &l.current_rel(&a(), &es)), Some(Before::Edits(_))));
        assert!(matches!(edits.before(&fs, &groups, &l.current_rel(&a(), &groups)), Some(Before::Edits(_))));
        // A copy check reads both: the game's Highlights file changed since its line.
        let game = format!("{}/Highlights/groups_hl.json", norm(&a().base(&l).unwrap()));
        let rec = norm(&crate::synced::record_path(&crate::synced::SYNCED_HIGHLIGHTS, &l, &a()));
        fs.put(&rec, line("Highlights/groups_hl.json", crate::synced::sync_hash(&groups, br#"{"6":["1|Guard|Attack"]}"#), None).as_bytes());
        fs.put(&game, br#"{"6":["1|Guard|Attack"]}"#);
        // (Copied from `b`'s copy: the files a copy check gives `target_conflicts`, as
        // `copy_conflicts` will once Highlights is one of the kinds carried.)
        let check = |copy: &[u8]| {
            let srcs: Copies = Ok(vec![(Kind::Highlights, groups.clone(), l.current_rel(&b(), &groups), Ok(Some(copy.to_vec())))]);
            let mut found = Found::default();
            target_conflicts(&fs, &l, &a(), &b(), &srcs, &crate::Versions::default(), &mut found);
            found
        };
        let copy = br#"{"6":["2|Man|Talk-to"]}"#;
        assert_eq!(check(copy).conflicts, [], "the game file as recorded");
        fs.put(&game, br#"{"6": ["1|Guard|Attack", "3|Cow|Attack"]}"#);
        assert_eq!(check(copy).conflicts, [Conflict { account: a(), kind: Kind::Highlights, side: Side::Game }]);
        // The copy would write what the game holds, in another order: nothing replaced.
        let copy = br#"{"6":["3|Cow|Attack","1|Guard|Attack"]}"#;
        assert_eq!(check(copy).conflicts, []);
        fs.fail_reads_under(&game);
        assert_eq!(check(copy).unchecked.iter().map(|u| u.kind).collect::<Vec<_>>(), [Kind::Highlights]);
    }

    /// An edited Highlights copy file sends the whole kind into the set of edited copies
    /// (a set holds a folder kind completely), and every file of it waits for that set,
    /// edited or not; a damaged Highlights record counts its files as edited, never the
    /// game files' with a good `synced.txt`; a copy folder that can't be listed fails the
    /// set.
    #[test]
    fn edited_highlights_copy_backs_up_whole_kind() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "copy");
        let files: [(&str, &[u8]); 3] = [("groups_hl.json", br#"{"6":["2|Man|Talk-to"]}"#), ("50_50_thl.json", br#"{"6":["0,3200,3200"]}"#), ("a.hl", b"old")];
        for (n, d) in files {
            fs.put(&hl_copy(&l, &a(), n), d);
        }
        fs.put(&hl_copy(&l, &a(), "notes.bak"), b"never carried");
        let groups = hl("groups_hl.json");
        let es = RelName::of(FileKind::EntrySwaps);
        let synced_line = |n: &str, d: &[u8]| (hl(n), 1, Some(crate::synced::sync_hash(&hl(n), d)));
        let mut rep = Report::default();
        record_synced(&fs, &l, &a(), &[synced_line(files[0].0, files[0].1), synced_line(files[1].0, files[1].1)], &[], &mut rep);
        let es_copy = bytes("copy", &a(), FileKind::EntrySwaps);
        record_synced(&fs, &l, &a(), &[(es.clone(), 2, Some(content_hash(&es_copy)))], &[], &mut rep);
        let dir = l.backup_dir_for(&a());
        let names = [es.clone(), groups.clone()];
        let shown = |v: Option<Vec<(RelName, Vec<u8>)>>| v.map(|v| v.into_iter().map(|(n, d)| (n.to_string(), d)).collect::<Vec<_>>());
        // Nothing edited (a.hl has no line: the app's own): no set, no wait.
        let mut edits = CopyEdits::of(&fs, &l, &a(), &dir, &names, &[], Origin::CopyFrom(a()));
        assert!(matches!(edits.before(&fs, &groups, &l.current_rel(&a(), &groups)), Some(Before::Nothing)));
        assert_eq!(shown(edits.to_back_up(&fs, &mut rep)), Some(vec![]));
        // One file edited (not the one written): the whole kind goes, and waits.
        fs.put(&hl_copy(&l, &a(), "50_50_thl.json"), br#"{"6":["0,3200,3200","0,3201,3201"]}"#);
        let mut edits = CopyEdits::of(&fs, &l, &a(), &dir, &names, &[], Origin::CopyFrom(a()));
        assert!(matches!(edits.before(&fs, &groups, &l.current_rel(&a(), &groups)), Some(Before::Edits(_))));
        assert!(matches!(edits.before(&fs, &es, &l.current_rel(&a(), &es)), Some(Before::Nothing)));
        let want: Vec<(String, Vec<u8>)> = [("Highlights/50_50_thl.json", &br#"{"6":["0,3200,3200","0,3201,3201"]}"#[..]), ("Highlights/a.hl", b"old"), ("Highlights/groups_hl.json", files[0].1)]
            .iter()
            .map(|(n, d)| (n.to_string(), d.to_vec()))
            .collect();
        assert_eq!(shown(edits.to_back_up(&fs, &mut rep)), Some(want.clone()));
        // A damaged Highlights record: its files count as edited; synced.txt's still not.
        let rec = norm(&crate::synced::record_path(&crate::synced::SYNCED_HIGHLIGHTS, &l, &a()));
        fs.put(&rec, b"damaged");
        let mut edits = CopyEdits::of(&fs, &l, &a(), &dir, &names, &[], Origin::CopyFrom(a()));
        assert!(matches!(edits.before(&fs, &es, &l.current_rel(&a(), &es)), Some(Before::Nothing)));
        assert!(matches!(edits.before(&fs, &groups, &l.current_rel(&a(), &groups)), Some(Before::Edits(_))));
        assert_eq!(shown(edits.to_back_up(&fs, &mut rep)), Some(want));
        // A copy folder that can't be listed: waits, and the set fails with a line.
        fs.fail_reads_under(&norm(&l.current_copies(&a()).join("Highlights")));
        let mut edits = CopyEdits::of(&fs, &l, &a(), &dir, &names, &[], Origin::CopyFrom(a()));
        assert!(matches!(edits.before(&fs, &groups, &l.current_rel(&a(), &groups)), Some(Before::Edits(_))));
        let mut rep = Report::default();
        assert_eq!(shown(edits.to_back_up(&fs, &mut rep)), None);
        assert!(rep.lines.iter().any(|x| x.text.starts_with("Could not back up") && x.text.contains("Highlights")), "{:#?}", rep.lines);
    }

    /// A file that can't be read is listed as not checked, never taken for unchanged; the
    /// other files and accounts are still checked.
    #[test]
    fn a_failed_check_is_listed_not_taken_for_no_conflict() {
        let unchecked = |found: &Found| found.unchecked.iter().map(|u| (u.account.clone(), u.kind)).collect::<Vec<_>>();
        let (fs, l) = seeded();
        assert_eq!(pull_all(&fs, &l, now()).unwrap().failures, 0);
        fs.put(&game_file(&l, &b(), FileKind::EntrySwaps), b"1\nplayed\n");
        fs.fail_reads_under(&game_file(&l, &a(), FileKind::EntrySwapsAlt));
        let found = copy_conflicts(&fs, &l, &c(), &[a(), b()], Kind::ALL, &crate::Versions::default(), false).unwrap();
        assert_eq!(unchecked(&found), [(a(), Kind::from(FileKind::EntrySwapsAlt))]);
        assert!(found.unchecked[0].why.contains("blocked"), "{:?}", found.unchecked);
        assert_eq!(found.conflicts, [conflict(b(), FileKind::EntrySwaps, Side::Game)]);
    }

    /// The record follows what was written: a copy that couldn't be written keeps its old
    /// line, so the next pull still warns about it.
    #[test]
    fn a_failed_pull_write_keeps_the_old_record_line() {
        let (fs, l) = seeded();
        assert_eq!(pull_all(&fs, &l, now()).unwrap().failures, 0);
        let before = recorded(&fs, &l, &a(), FileKind::EntrySwaps).unwrap();
        fs.put(&game_file(&l, &a(), FileKind::EntrySwaps), b"1\nplayed\n");
        fs.put(&game_file(&l, &a(), FileKind::Preferences2), &bytes("played", &a(), FileKind::Preferences2));
        fs.fail_writes_under(&cur_file(&l, &a(), FileKind::EntrySwaps));
        let rep = pull_all(&fs, &l, now() + chrono::Duration::minutes(1)).unwrap();
        assert_eq!(rep.op_failures(), 1, "{:#?}", rep.lines);
        assert_eq!(recorded(&fs, &l, &a(), FileKind::EntrySwaps).unwrap(), before, "not written: its line stays");
        let h = hex(&bytes("played", &a(), FileKind::Preferences2));
        assert_eq!(recorded(&fs, &l, &a(), FileKind::Preferences2), Some((h.clone(), h)), "written: its line follows");
    }

    /// A Save to the game leaves the game file and its copy both holding the saved bytes:
    /// their line says so, so a game that writes the file again after the save is no reason
    /// for Pull to warn (the copy is as saved), but is for Push (the game changed since).
    #[test]
    fn save_to_the_game_records_the_sync() {
        let (fs, l) = seeded();
        assert_eq!(pull_all(&fs, &l, now()).unwrap().failures, 0);
        let k = FileKind::EntrySwaps;
        let saved = b"1\nsaved\n".to_vec();
        let rep = save_profile(&fs, &l, &SaveTarget::Game(a()), &[(k, saved.clone())], &[], now() + chrono::Duration::minutes(1), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        assert_eq!(recorded(&fs, &l, &a(), k), Some((hex(&saved), hex(&saved))));
        let alt = hex(&bytes("game", &a(), FileKind::EntrySwapsAlt));
        assert_eq!(recorded(&fs, &l, &a(), FileKind::EntrySwapsAlt), Some((alt.clone(), alt)), "files not saved keep their line");
        // The game writes the file again after the save: a copy over it warns.
        fs.put(&game_file(&l, &a(), k), b"1\nplayed\n");
        assert_eq!(copy_conflicts(&fs, &l, &b(), &[a()], Kind::ALL, &crate::Versions::default(), false).unwrap().conflicts, vec![conflict(a(), k, Side::Game)]);
        // An unchanged game file whose copy is brought in line gets its line too.
        let (fs, l) = seeded();
        assert_eq!(pull_all(&fs, &l, now()).unwrap().failures, 0);
        fs.put(&game_file(&l, &a(), k), &saved);
        let rep = save_profile(&fs, &l, &SaveTarget::Game(a()), &[(k, saved.clone())], &[], now() + chrono::Duration::minutes(1), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        assert_eq!(recorded(&fs, &l, &a(), k), Some((hex(&saved), hex(&saved))));
    }

    /// A Save to the game backs up only the game's files (its snapshot): the copy in `current/` is brought
    /// in line without a backup of its own, and the sync record follows.
    #[test]
    fn a_save_backs_up_only_the_game_files() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "cur");
        let k = FileKind::EntrySwaps;
        let new = bytes("new", &b(), k);
        let rep = save_profile(&fs, &l, &SaveTarget::Game(b()), &[(k, new.clone())], &[], now(), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        let made: Vec<String> = fs.paths().into_iter().filter(|p| p.starts_with(&backups(&b())) && !is_mark(p)).collect();
        assert_eq!(made.len(), 3, "the game's three files, nothing of the copy: {made:?}");
        for p in &made {
            assert!(FileKind::ALL.iter().any(|k| fs.get(p).unwrap() == bytes("game", &b(), *k)), "{p}: a game file");
        }
        assert_eq!(fs.get(&game_file(&l, &b(), k)).unwrap(), new);
        assert_eq!(fs.get(&cur_file(&l, &b(), k)).unwrap(), new, "the copy in line");
        assert_eq!(recorded(&fs, &l, &b(), k), Some((hex(&new), hex(&new))));
        let lines = rep.lines.iter().filter(|x| matches!(x.subject, Some(Subject::Backup(_)))).count();
        assert_eq!(lines, 3, "one backup line per game file: {:#?}", rep.lines);
    }

    /// Each operation's backup set records what made it: Save (to the game and to a
    /// folder), Back up now, Copy from (each target's set, and the source's edited copies
    /// before its pull), Restore (the restored set's time).
    #[test]
    fn each_operation_records_its_origin() {
        use crate::backup::{list_backups, Origin};
        use crate::restore::tests::{put_set, set_at};
        let (fs, l) = seeded();
        seed_current(&fs, &l, "cur");
        let k = FileKind::EntrySwaps;
        let newest = |a: &AccountId| list_backups(&fs, &l, a).first().map(|s| s.origin.clone()).unwrap();
        let t = |m: i64| now() + chrono::Duration::minutes(m);
        save_profile(&fs, &l, &SaveTarget::Game(b()), &[(k, bytes("new", &b(), k))], &[], t(1), &crate::Versions::default()).unwrap();
        assert_eq!(newest(&b()), Some(Origin::Save));
        let (dir, backup_dir) = (PathBuf::from("/folder"), PathBuf::from("/folder-backups"));
        fs.put(&norm(&dir.join(k.file_name())), b"1\nold\n");
        save_profile(&fs, &l, &SaveTarget::Folder { dir, backup_dir: backup_dir.clone() }, &[(k, b"1\nnew\n".to_vec())], &[], t(2), &crate::Versions::default()).unwrap();
        let set = crate::backup::grouped(&backup_dir, fs.list_entries_deep(&backup_dir).unwrap());
        assert_eq!(set.iter().map(|s| s.origin.clone()).collect::<Vec<_>>(), [Some(Origin::Save)]);
        back_up_now(&fs, &l, &a(), t(3)).unwrap();
        assert_eq!(newest(&a()), Some(Origin::BackUpNow));
        // The source's copy edited since its sync: backed up before the pull (a Copy's
        // first step) refreshes it.
        assert_eq!(pull_account(&fs, &l, &a(), t(4)).unwrap().failures, 0);
        fs.put(&cur_file(&l, &a(), k), b"1\nedited\n");
        assert_eq!(pull_account(&fs, &l, &a(), t(5)).unwrap().failures, 0);
        assert_eq!(newest(&a()), Some(Origin::CopyFrom(a())));
        push(&fs, &l, &PushSource::From(a()), &[c()], &[k.into()], t(6), &crate::Versions::default()).unwrap();
        assert_eq!(newest(&c()), Some(Origin::CopyFrom(a())));
        put_set(&fs, &b(), "2026-12-01_12-00-00Z", "bk");
        let from = set_at(&fs, &l, &b(), "2026-12-01_12-00-00Z");
        crate::restore::restore_to_game(&fs, &l, &b(), &from, t(7), &crate::Versions::default()).unwrap();
        assert_eq!(newest(&b()), Some(Origin::Restore(from.at)));
    }

    /// A Save whose game file or copy couldn't be written keeps that file's old line, and a
    /// Save to a folder of copies (the editor's own edits) leaves the record alone.
    #[test]
    fn a_save_that_did_not_reach_both_keeps_the_old_record_line() {
        let k = FileKind::EntrySwaps;
        let saved = b"1\nsaved\n".to_vec();
        for blocked in [true, false] {
            let (fs, l) = seeded();
            assert_eq!(pull_all(&fs, &l, now()).unwrap().failures, 0);
            let before = record_of(&fs, &l, &a()).unwrap();
            let fail = if blocked { game_file(&l, &a(), k) } else { cur_file(&l, &a(), k) };
            fs.fail_writes_under(&fail);
            let rep = save_profile(&fs, &l, &SaveTarget::Game(a()), &[(k, saved.clone())], &[], now() + chrono::Duration::minutes(1), &crate::Versions::default()).unwrap();
            assert_eq!(rep.op_failures(), 1, "{:#?}", rep.lines);
            assert_eq!(record_of(&fs, &l, &a()).unwrap(), before, "game written: {}", !blocked);
        }
        let (fs, l) = seeded();
        assert_eq!(pull_all(&fs, &l, now()).unwrap().failures, 0);
        let before = record_of(&fs, &l, &a()).unwrap();
        let rep = save_profile(&fs, &l, &SaveTarget::current(&l, &a()), &[(k, saved.clone())], &[], now() + chrono::Duration::minutes(1), &crate::Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        assert_eq!(fs.get(&cur_file(&l, &a(), k)).unwrap(), saved);
        assert_eq!(record_of(&fs, &l, &a()).unwrap(), before, "a save to the copies is an edit the warnings protect");
    }

    /// A record that can't be read is not written over with one run's lines: it stays,
    /// and Results says the state was not recorded.
    #[test]
    fn an_unreadable_record_is_not_written_over() {
        let (fs, l) = seeded();
        assert_eq!(pull_all(&fs, &l, now()).unwrap().failures, 0);
        let record = norm(&crate::synced::record_path(&crate::synced::SYNCED, &l, &a()));
        let before = fs.get(&record).unwrap();
        fs.put(&game_file(&l, &a(), FileKind::EntrySwaps), b"1\nplayed\n");
        fs.fail_reads_under(&record);
        let rep = pull_all(&fs, &l, now() + chrono::Duration::minutes(1)).unwrap();
        let line = format!("Could not record the sync state of {}: ", a().key());
        assert!(rep.lines.iter().any(|x| !x.ok && x.text.starts_with(&line)), "{:#?}", rep.lines);
        assert_eq!((rep.failures, rep.op_failures()), (1, 0));
        assert_eq!(fs.get(&record).unwrap(), before, "left as it was");
        assert_eq!(fs.get(&cur_file(&l, &a(), FileKind::EntrySwaps)).unwrap(), b"1\nplayed\n", "pulled");
    }

    #[test]
    fn record_write_failure_does_not_fail_the_run() {
        let (fs, l) = seeded();
        fs.fail_writes_under(&norm(&crate::synced::record_path(&crate::synced::SYNCED, &l, &a())));
        let rep = pull_all(&fs, &l, now()).unwrap();
        let line = format!("Could not record the sync state of {}: ", a().key());
        assert!(rep.lines.iter().any(|x| !x.ok && x.text.starts_with(&line)), "{:#?}", rep.lines);
        assert_eq!((rep.failures, rep.op_failures()), (1, 0));
        assert_eq!(fs.get(&cur_file(&l, &a(), FileKind::EntrySwaps)).unwrap(), bytes("game", &a(), FileKind::EntrySwaps), "pulled");
    }

    #[test]
    fn synced_record_is_not_a_copy() {
        let (fs, l) = seeded();
        // A folder holding only a record is no account's copies.
        fs.put(&norm(&crate::synced::record_path(&crate::synced::SYNCED, &l, &c())), b"");
        assert!(!crate::accounts::accounts_with_copies(&fs, &l).contains(&c()));
        // Deleting the copy folder takes the record with it.
        assert_eq!(pull_all(&fs, &l, now()).unwrap().failures, 0);
        assert!(record_of(&fs, &l, &a()).is_some());
        let rep = delete_account(&fs, &l, &a(), DeleteParts::COPY).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        assert_eq!(record_of(&fs, &l, &a()), None);
    }

    // ---- The version rule at the write (S2-1), the game check per target (W-9) ----

    const SWAPS_V1: &[u8] = b"1\nBank,Withdraw-1\n";
    const SWAPS_V2: &[u8] = b"2\nBank,Withdraw-1\n";

    /// Where `target` keeps its `k` file.
    fn target_file(l: &Layout, target: &SaveTarget, k: FileKind) -> String {
        match target {
            SaveTarget::Game(x) => game_file(l, x, k),
            SaveTarget::Folder { dir, .. } => norm(&dir.join(k.file_name())),
        }
    }

    /// A save never writes over a file that is now in another version than the edits,
    /// whatever happened since its disk check, nor backs it up: the line says why. In the
    /// game and in a folder of copies; accepting the other version changes nothing.
    #[test]
    fn save_never_writes_over_another_version() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "cur");
        let k = FileKind::EntrySwaps;
        for ok in [Versions::default(), accepting(&[(crate::Format::Swaps, "2")])] {
            for target in [SaveTarget::Game(a()), SaveTarget::current(&l, &a())] {
                let dst = target_file(&l, &target, k);
                fs.put(&dst, SWAPS_V2);
                let rep = save_profile(&fs, &l, &target, &[(k, SWAPS_V1.to_vec())], &[], now(), &ok).unwrap();
                assert_eq!(rep.op_failures(), 1, "{:#?}", rep.lines);
                let line = "entryswaps.dat is version 2 on disk and the changes are version 1; it was not written over";
                assert!(fail_texts(&rep).iter().any(|t| t.contains(line)), "{:#?}", rep.lines);
                assert_eq!(fs.get(&dst).unwrap(), SWAPS_V2);
                assert_eq!(count_under(&fs, &backups(&a())), 0, "no backup");
            }
        }
        // The game's copy is not brought in line with a file that wasn't written.
        assert_eq!(fs.get(&cur_file(&l, &a(), k)).unwrap(), SWAPS_V2);
    }

    /// A damaged file on disk has no version: a save mends it, after a backup. A file that
    /// only lacks its final newline is whole once the game is closed (see W-3).
    #[test]
    fn save_writes_over_a_damaged_file() {
        let k = FileKind::EntrySwaps;
        for disk in [&b"1\nWithdraw"[..], b"Withdraw\n", b""] {
            let (fs, l) = seeded();
            fs.put(&game_file(&l, &a(), k), disk);
            let rep = save_profile(&fs, &l, &SaveTarget::Game(a()), &[(k, SWAPS_V1.to_vec())], &[], now(), &Versions::default()).unwrap();
            assert_eq!(rep.failures, 0, "{disk:?}: {:#?}", rep.lines);
            assert_eq!(fs.get(&game_file(&l, &a(), k)).unwrap(), SWAPS_V1);
            let backup = format!("{}2026-12-03_10-00-00Z/entryswaps.dat", backups(&a()));
            assert_eq!(fs.get(&backup).as_deref(), Some(disk), "backed up first");
        }
    }

    /// Edits in a version that isn't accepted are never written, the file on disk in the
    /// same version or not.
    #[test]
    fn save_refuses_an_unaccepted_version_it_would_write() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "cur");
        let k = FileKind::EntrySwaps;
        let edited = b"2\nBank,Withdraw-All\n".to_vec();
        for target in [SaveTarget::Game(a()), SaveTarget::current(&l, &a())] {
            let dst = target_file(&l, &target, k);
            fs.put(&dst, SWAPS_V2);
            let rep = save_profile(&fs, &l, &target, &[(k, edited.clone())], &[], now(), &Versions::default()).unwrap();
            assert_eq!(rep.op_failures(), 1, "{:#?}", rep.lines);
            assert!(fail_texts(&rep).iter().any(|t| t.contains("entryswaps.dat is version 2, not accepted for editing yet; it was not written")), "{:#?}", rep.lines);
            assert_eq!(fs.get(&dst).unwrap(), SWAPS_V2);
            // Accepted, it is written.
            let rep = save_profile(&fs, &l, &target, &[(k, edited.clone())], &[], now(), &accepting(&[(crate::Format::Swaps, "2")])).unwrap();
            assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
            assert_eq!(fs.get(&dst).unwrap(), edited);
        }
    }

    /// A copy to several accounts checks the game before each: once the user starts it,
    /// no further account is written, and each of them has a line that says why.
    #[test]
    fn push_checks_the_game_before_each_target() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "cur");
        let (before_c, before_b) = (game_and_backups(&fs, &l, &c()), game_and_backups(&fs, &l, &b()));
        // The game starts as soon as the first account's files are being written.
        fs.set_running_after_writes(1);
        let rep = push(&fs, &l, &PushSource::Each, &[a(), c(), b()], Kind::ALL, now(), &Versions::default()).unwrap();
        for k in FileKind::ALL {
            assert_eq!(fs.get(&game_file(&l, &a(), k)).unwrap(), bytes("cur", &a(), k), "the first account is written");
        }
        assert_eq!(game_and_backups(&fs, &l, &c()), before_c, "the second is not");
        assert_eq!(game_and_backups(&fs, &l, &b()), before_b, "nor the third");
        assert_eq!(
            fail_texts(&rep),
            [format!("{}: not copied: the game is running", c().key()), format!("{}: not copied: the game is running", b().key())]
        );
    }

    /// A push writes only the kinds asked for; the others are left as they are.
    #[test]
    fn push_writes_only_the_kinds_asked() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "cur");
        let rep = push(&fs, &l, &PushSource::Each, &[a()], &[FileKind::EntrySwapsAlt.into()], now(), &Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        for k in FileKind::ALL {
            let tag = if k == FileKind::EntrySwapsAlt { "cur" } else { "game" };
            assert_eq!(fs.get(&game_file(&l, &a(), k)).unwrap(), bytes(tag, &a(), k), "{k:?}");
        }
    }

    /// A copy without a final newline (saved by Notepad, say) is whole: nothing writes
    /// copies while a push runs, so it is pushed (W-3).
    #[test]
    fn a_copy_without_a_final_newline_is_pushed() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "cur");
        fs.put(&cur_file(&l, &a(), FileKind::EntrySwaps), b"1\nBank,Withdraw-1");
        let rep = push(&fs, &l, &PushSource::Each, &[a()], Kind::ALL, now(), &Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        assert_eq!(fs.get(&game_file(&l, &a(), FileKind::EntrySwaps)).unwrap(), b"1\nBank,Withdraw-1");
    }

    /// A game file without a final newline may be mid-write only while the game runs: then
    /// a pull leaves it ("cut short"); with the game closed it is pulled.
    #[test]
    fn a_game_file_without_a_final_newline_is_cut_short_while_the_game_runs() {
        let k = FileKind::EntrySwaps;
        for running in [true, false] {
            let (fs, l) = seeded();
            seed_current(&fs, &l, "old");
            fs.put(&game_file(&l, &a(), k), b"1\nBank,Withdraw-1");
            let mut rep = Report::default();
            pull_one(&fs, &l, &a(), Kind::ALL, now(), &mut Some(running), &mut rep);
            if running {
                assert_eq!(rep.failures, 1, "{:#?}", rep.lines);
                assert!(fail_texts(&rep)[0].contains("it is cut short"), "{:#?}", rep.lines);
                assert_eq!(fs.get(&cur_file(&l, &a(), k)).unwrap(), bytes("old", &a(), k));
            } else {
                assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
                assert_eq!(fs.get(&cur_file(&l, &a(), k)).unwrap(), b"1\nBank,Withdraw-1");
            }
        }
    }

    #[test]
    fn looks_damaged_at_rest_ignores_only_the_final_newline() {
        for kind in [FileKind::EntrySwaps, FileKind::EntrySwapsAlt] {
            assert!(looks_damaged(kind, b"1\nA,x").is_some());
            assert_eq!(looks_damaged_at_rest(kind, b"1\nA,x"), None);
            assert_eq!(looks_damaged_at_rest(kind, b"1"), None);
            assert!(looks_damaged_at_rest(kind, b"").is_some());
            assert!(looks_damaged_at_rest(kind, b"v1\nA,x\n").is_some());
        }
        assert!(looks_damaged_at_rest(FileKind::Preferences2, &short_prefs("x", &a())).is_some());
    }

    /// Save checks the game (and refuses while it runs) for the game and for a PC
    /// client's account folder only.
    #[test]
    fn needs_game_closed_for_the_game_and_pc_account_folders() {
        let l = layout();
        assert!(SaveTarget::Game(a()).needs_game_closed(&l));
        assert!(!SaveTarget::current(&l, &a()).needs_game_closed(&l));
        let pc = SaveTarget::Folder { dir: pc_a().base(&l).unwrap(), backup_dir: "/bk".into() };
        assert!(pc.needs_game_closed(&l));
        assert!(!SaveTarget::Folder { dir: "/elsewhere".into(), backup_dir: "/bk".into() }.needs_game_closed(&l));
        // Shaped like a client account folder (`users/<id>`): closed too, whether or not
        // the client's folder is known (a start folder opens before it is looked for).
        let none = Layout::desktop("/s".into(), None);
        for dir in ["/x/Old School Runescape/users/123", "/y/Users/42"] {
            assert!(SaveTarget::Folder { dir: dir.into(), backup_dir: "/bk".into() }.needs_game_closed(&none), "{dir}");
        }
        for dir in ["/x/users/notes", "/x/backup/123", "/s/current/pc-123"] {
            assert!(!SaveTarget::Folder { dir: dir.into(), backup_dir: "/bk".into() }.needs_game_closed(&none), "{dir}");
        }
    }

    /// A pull whose account listing failed says so: logging in is not the problem.
    #[test]
    fn pull_reports_a_failed_listing_not_log_in_first() {
        let (fs, l) = seeded();
        fs.fail_reads_under(&norm(&l.u0_users));
        let rep = pull_account(&fs, &l, &a(), now()).unwrap();
        let bad = fail_texts(&rep);
        assert_eq!(bad.len(), 1, "{bad:#?}");
        assert!(bad[0].starts_with("Could not read the accounts on") && bad[0].contains("nothing was copied") && !bad[0].contains("log in"), "{bad:#?}");
    }

    /// Without root every operation is refused the one way: `Err(NoRoot)`.
    #[test]
    fn no_root_is_refused_by_every_op() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "cur");
        fs.set_root(false);
        let none = Versions::default();
        assert_eq!(pull_account(&fs, &l, &a(), now()), Err(Refused::NoRoot));
        assert_eq!(push(&fs, &l, &PushSource::Each, &[a()], Kind::ALL, now(), &none), Err(Refused::NoRoot));
        assert_eq!(push_pc(&fs, &l, &PushSource::Each, &[pc_a()], Kind::ALL, now(), &none), Err(Refused::NoRoot));
        assert_eq!(crate::retention::apply(&fs, &l, crate::retention::Keep::Forever, &[]), Err(Refused::NoRoot));
        assert_eq!(crate::removed::remove(&fs, &l, &a()), Err(Refused::NoRoot));
        assert!(matches!(crate::removed::bring_back(&fs, &l, &a(), None), Err(Refused::NoRoot)));
    }

    // ---- Snapshots: every game file of the account, one set, before each write ----

    /// The sets in `a`'s backups, newest first: each as its files' kinds and bytes.
    fn sets_of(fs: &MemFs, l: &Layout, a: &AccountId) -> Vec<Vec<(FileKind, Vec<u8>)>> {
        crate::backup::list_backups(fs, l, a)
            .into_iter()
            .map(|s| s.files.iter().map(|f| (f.kind.single().unwrap(), fs.get(&norm(&f.path)).unwrap())).collect())
            .collect()
    }

    /// `a`'s game files as they are: each kind it has, with its bytes.
    fn game_now(fs: &MemFs, l: &Layout, a: &AccountId) -> Vec<(FileKind, Vec<u8>)> {
        FileKind::ALL.into_iter().filter_map(|k| fs.get(&game_file(l, a, k)).map(|d| (k, d))).collect()
    }

    /// A save of one file backs up all of the account's game files, as one set.
    #[test]
    fn a_save_snapshots_every_game_file() {
        let (fs, l) = seeded();
        let before = game_now(&fs, &l, &b());
        let k = FileKind::EntrySwaps;
        let rep = save_profile(&fs, &l, &SaveTarget::Game(b()), &[(k, bytes("new", &b(), k))], &[], now(), &Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        assert_eq!(sets_of(&fs, &l, &b()), vec![before], "one set of the three files as they were");
    }

    /// A push of one kind backs up every game file of each target it writes.
    #[test]
    fn a_push_snapshots_every_game_file_of_each_target() {
        let (fs, l) = seeded();
        seed_current(&fs, &l, "cur");
        let before = game_now(&fs, &l, &b());
        let rep = push(&fs, &l, &PushSource::From(a()), &[b()], &[FileKind::EntrySwapsAlt.into()], now(), &Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        assert_eq!(sets_of(&fs, &l, &b()), vec![before]);
        assert!(sets_of(&fs, &l, &a()).is_empty(), "the source is not written");
    }

    /// A restore of one file backs up every game file first.
    #[test]
    fn a_restore_snapshots_every_game_file() {
        let (fs, l) = seeded();
        let before = game_now(&fs, &l, &a());
        crate::restore::tests::put_set(&fs, &a(), "2026-12-01_12-00-00Z", "bk");
        let mut set = crate::restore::tests::set_at(&fs, &l, &a(), "2026-12-01_12-00-00Z");
        set.files.retain(|f| f.kind == FileKind::EntrySwaps.into());
        let rep = crate::restore::restore_to_game(&fs, &l, &a(), &set, now(), &Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        assert_eq!(fs.get(&game_file(&l, &a(), FileKind::EntrySwaps)).unwrap(), bytes("bk", &a(), FileKind::EntrySwaps));
        assert_eq!(fs.get(&game_file(&l, &a(), FileKind::Preferences2)).unwrap(), bytes("game", &a(), FileKind::Preferences2), "only the ticked file");
        assert_eq!(sets_of(&fs, &l, &a())[0], before, "the newest set: the game's three files");
    }

    /// A file the account lacks is left out of its snapshot.
    #[test]
    fn a_snapshot_leaves_out_missing_files() {
        let (fs, l) = seeded();
        fs.remove(&game_file(&l, &b(), FileKind::EntrySwapsAlt));
        let before = game_now(&fs, &l, &b());
        assert_eq!(before.len(), 2);
        let k = FileKind::EntrySwaps;
        let rep = save_profile(&fs, &l, &SaveTarget::Game(b()), &[(k, bytes("new", &b(), k))], &[], now(), &Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        assert_eq!(sets_of(&fs, &l, &b()), vec![before]);
    }

    /// Dedupe is per snapshot: no new set when every file equals the newest set (the same
    /// files); one changed file, or a newest set of other files, makes a whole new set.
    #[test]
    fn a_snapshot_like_the_newest_set_makes_none() {
        let k = FileKind::EntrySwaps;
        let save = |fs: &MemFs, l: &Layout, tag: &str, secs: i64| {
            let rep = save_profile(fs, l, &SaveTarget::Game(b()), &[(k, bytes(tag, &b(), k))], &[], now() + chrono::Duration::seconds(secs), &Versions::default()).unwrap();
            assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
            rep
        };
        let (fs, l) = seeded();
        save(&fs, &l, "one", 0);
        // The game file goes back as it was (the game wrote it): the same three files.
        fs.put(&game_file(&l, &b(), k), &bytes("game", &b(), k));
        let rep = save(&fs, &l, "two", 1);
        assert_eq!(sets_of(&fs, &l, &b()).len(), 1, "no new set");
        let there = rep.lines.iter().filter(|x| matches!(x.subject, Some(Subject::BackupThere(_)))).count();
        assert_eq!(there, 3, "the newest set named: {:#?}", rep.lines);
        // Now the game holds "two": one file differs, so all three are backed up anew.
        let now_game = game_now(&fs, &l, &b());
        save(&fs, &l, "three", 2);
        let sets = sets_of(&fs, &l, &b());
        assert_eq!(sets.len(), 2);
        assert_eq!(sets[0], now_game);
        // A newest set of fewer files is not the same snapshot.
        let (fs, l) = seeded();
        let dir = backups(&b());
        fs.put(&format!("{dir}2026-12-01_12-00-00Z/entryswaps.dat"), &bytes("game", &b(), k));
        save(&fs, &l, "one", 0);
        assert_eq!(sets_of(&fs, &l, &b()).len(), 2, "a full set beside the one-file set");
        assert_eq!(sets_of(&fs, &l, &b())[0].len(), 3);
    }

    /// Back up now makes a set of every game file, unless the newest set holds the same
    /// kinds with the same bytes: then none, and the report names that set's files
    /// (`BackupThere`). Refused while the game runs and without root.
    #[test]
    fn back_up_now_makes_a_snapshot_unless_the_newest_is_the_same() {
        let (fs, l) = seeded();
        fs.remove(&game_file(&l, &b(), FileKind::Preferences2));
        let before = game_now(&fs, &l, &b());
        let rep = back_up_now(&fs, &l, &b(), now()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        let made = |rep: &Report| rep.lines.iter().filter(|x| matches!(x.subject, Some(Subject::Backup(_)))).count();
        let there = |rep: &Report| rep.lines.iter().filter(|x| matches!(x.subject, Some(Subject::BackupThere(_)))).count();
        assert_eq!((made(&rep), there(&rep)), (2, 0), "{:#?}", rep.lines);
        let rep = back_up_now(&fs, &l, &b(), now() + chrono::Duration::minutes(1)).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        assert_eq!((made(&rep), there(&rep)), (0, 2), "the same: none made: {:#?}", rep.lines);
        assert_eq!(sets_of(&fs, &l, &b()), vec![before.clone()], "one set");
        // A changed file: a new set.
        fs.put(&game_file(&l, &b(), FileKind::EntrySwaps), &bytes("played", &b(), FileKind::EntrySwaps));
        let rep = back_up_now(&fs, &l, &b(), now() + chrono::Duration::minutes(2)).unwrap();
        assert_eq!((made(&rep), there(&rep)), (2, 0), "{:#?}", rep.lines);
        let all = snapshot(&fs);
        fs.set_running(true);
        assert_eq!(back_up_now(&fs, &l, &b(), now()), Err(Refused::GameRunning));
        fs.set_running(false);
        fs.set_root(false);
        assert_eq!(back_up_now(&fs, &l, &b(), now()), Err(Refused::NoRoot));
        assert_eq!(snapshot(&fs), all, "nothing written");
    }

    /// M-2: a running check that can't tell (a Flatpak that can't see the game, `ps`
    /// failing) is refused with its reason, not as "The game is running", and nothing is
    /// written.
    #[test]
    fn a_running_check_that_cannot_tell_says_why() {
        let (fs, l) = seeded();
        let all = snapshot(&fs);
        fs.set_running_unknown(Some("the app runs in a Flatpak, which can't see the game"));
        let want = Refused::CheckFailed("Whether the game is running can't be told (the app runs in a Flatpak, which can't see the game), so nothing was written to the game".into());
        assert_eq!(check_closed(&fs), Err(want.clone()));
        assert_eq!(back_up_now(&fs, &l, &b(), now()), Err(want));
        assert_eq!(snapshot(&fs), all, "nothing written");
        fs.set_running_unknown(None);
        assert_eq!(check_closed(&fs), Ok(()));
    }

    /// I1: tapping Back up now again and again while nothing changes never pushes older,
    /// different backups out under "The last N": no set is made, so nothing is pruned.
    #[test]
    fn repeated_back_up_now_never_prunes_distinct_backups() {
        let (fs, l) = seeded();
        let old = old_backups(&fs, &b(), 5);
        keep_last(&fs, &l, 5);
        let first = back_up_now(&fs, &l, &b(), now()).unwrap();
        assert_eq!(pruned(&first).len(), 1, "the new set pushes the oldest out: {:#?}", first.lines);
        for i in 1..=5 {
            let rep = back_up_now(&fs, &l, &b(), now() + chrono::Duration::minutes(i)).unwrap();
            assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
            assert!(pruned(&rep).is_empty(), "{:#?}", rep.lines);
        }
        assert!(old[1..].iter().all(|p| fs.get(p).is_some()), "the 4 other old backups stay");
    }

    /// A pull (a Copy's refresh of its source) backs up a working copy before writing over
    /// it only when the copy holds what its sync record says it was not: edits saved into
    /// `current/<key>/`, which exist nowhere else. A copy as the last sync left it gets
    /// no backup.
    #[test]
    fn a_pull_backs_up_only_a_copy_edited_since_its_sync() {
        let (fs, l) = seeded();
        assert_eq!(pull_all(&fs, &l, now()).unwrap().failures, 0);
        let k = FileKind::EntrySwaps;
        // The game changes; the copy is as synced: no backup.
        fs.put(&game_file(&l, &a(), k), &bytes("played", &a(), k));
        let rep = pull_account(&fs, &l, &a(), now() + chrono::Duration::seconds(1)).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        assert_eq!(count_under(&fs, &backups(&a())), 0, "a copy as synced is not backed up");
        // The user saves into current/<key>/: the next pull backs that up first.
        fs.put(&cur_file(&l, &a(), k), &bytes("mine", &a(), k));
        fs.put(&game_file(&l, &a(), k), &bytes("played again", &a(), k));
        let rep = pull_account(&fs, &l, &a(), now() + chrono::Duration::seconds(2)).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        let made: Vec<String> = fs.paths().into_iter().filter(|p| p.starts_with(&backups(&a())) && !is_mark(p)).collect();
        assert_eq!(made.len(), 1, "only the edited copy: {made:?}");
        assert_eq!(fs.get(&made[0]).unwrap(), bytes("mine", &a(), k));
        assert_eq!(fs.get(&cur_file(&l, &a(), k)).unwrap(), bytes("played again", &a(), k), "then refreshed");
        assert!(rep.lines.iter().any(|x| matches!(x.subject, Some(Subject::Backup(_)))), "{:#?}", rep.lines);
    }

    /// Save and Restore also bring the copy in `current/<key>/` in line: a copy file edited
    /// since its sync (saved there with Open folder…) is backed up first, as a pull does;
    /// so is one whose game file already held the bytes (the copy's catch-up). A copy as
    /// synced gets no backup.
    #[test]
    fn save_and_restore_back_up_a_copy_edited_since_its_sync() {
        let k = FileKind::EntrySwaps;
        let copy_backups = |fs: &MemFs, mine: &[u8]| fs.paths().into_iter().filter(|p| p.starts_with(&backups(&a())) && fs.get(p).as_deref() == Some(mine)).count();
        for how in ["save", "restore", "catch-up"] {
            let (fs, l) = seeded();
            assert_eq!(pull_all(&fs, &l, now()).unwrap().failures, 0);
            crate::restore::tests::put_set(&fs, &a(), "2026-12-01_12-00-00Z", "bk");
            let mine = bytes("mine", &a(), k);
            fs.put(&cur_file(&l, &a(), k), &mine);
            let later = now() + chrono::Duration::seconds(5);
            let rep = match how {
                "save" => save_profile(&fs, &l, &SaveTarget::Game(a()), &[(k, bytes("new", &a(), k))], &[], later, &Versions::default()).unwrap(),
                "restore" => {
                    let set = crate::restore::tests::set_at(&fs, &l, &a(), "2026-12-01_12-00-00Z");
                    crate::restore::restore_to_game(&fs, &l, &a(), &set, later, &Versions::default()).unwrap()
                }
                _ => save_profile(&fs, &l, &SaveTarget::Game(a()), &[(k, bytes("game", &a(), k))], &[], later, &Versions::default()).unwrap(),
            };
            assert_eq!(rep.failures, 0, "{how}: {:#?}", rep.lines);
            assert_eq!(copy_backups(&fs, &mine), 1, "{how}: the edited copy is backed up");
            assert_ne!(fs.get(&cur_file(&l, &a(), k)).unwrap(), mine, "{how}: then brought in line");
        }
        // A copy as synced: nothing of it is backed up.
        let (fs, l) = seeded();
        assert_eq!(pull_all(&fs, &l, now()).unwrap().failures, 0);
        let rep = save_profile(&fs, &l, &SaveTarget::Game(a()), &[(k, bytes("new", &a(), k))], &[], now() + chrono::Duration::seconds(5), &Versions::default()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        assert_eq!(count_under(&fs, &backups(&a())), 3, "the snapshot only");
    }

    /// A restore of some files of a set keeps the whole set through the prune of the same
    /// run: the files it left unticked are not deleted, even from the oldest set kept.
    #[test]
    fn a_partial_restore_keeps_its_whole_set() {
        let (fs, l) = seeded();
        crate::retention::write(&fs, &l, crate::retention::Keep::Last(5)).unwrap();
        let days = ["2026-11-26_12-00-00Z", "2026-11-27_12-00-00Z", "2026-11-28_12-00-00Z", "2026-11-29_12-00-00Z", "2026-11-30_12-00-00Z"];
        for d in days {
            for kind in FileKind::ALL {
                fs.put(&format!("{}{d}/{}", backups(&a()), kind.file_name()), &bytes(d, &a(), kind));
            }
        }
        let set = crate::restore::tests::set_at(&fs, &l, &a(), days[0]);
        let rep = crate::restore::restore_kinds_to_game(&fs, &l, &a(), &set, &[FileKind::EntrySwaps.into()], now(), &Versions::default()).unwrap();
        let to_game = rep.lines.iter().filter(|r| matches!(&r.subject, Some(Subject::Copied { to: End::Game { .. }, .. }))).count();
        assert_eq!(to_game, 1, "only the ticked file: {:#?}", rep.lines);
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        for kind in FileKind::ALL {
            assert!(fs.get(&format!("{}{}/{}", backups(&a()), days[0], kind.file_name())).is_some(), "{kind:?} of the restored set is kept");
        }
    }

    /// The edit check leans toward a backup: a sync record that can't be read or is
    /// damaged counts every copy file as edited, and so does a copy file that can't be
    /// read (whose backup then fails, so it is not overwritten).
    #[test]
    fn the_copy_edit_check_leans_toward_a_backup() {
        let k = FileKind::EntrySwaps;
        let stem = |p: &String| p.starts_with(&backups(&a())) && p.ends_with("/entryswaps.dat");
        for how in ["damaged record", "unreadable record"] {
            let (fs, l) = seeded();
            assert_eq!(pull_all(&fs, &l, now()).unwrap().failures, 0);
            // A copy unlike the game's, so its backup is not the snapshot's ("already there").
            fs.put(&cur_file(&l, &a(), k), &bytes("mine", &a(), k));
            let record = crate::synced::record_path(&crate::synced::SYNCED, &l, &a()).to_string_lossy().replace('\\', "/");
            if how == "damaged record" {
                fs.put(&record, b"not a record");
            } else {
                fs.fail_reads_under(&record);
            }
            let rep = save_profile(&fs, &l, &SaveTarget::Game(a()), &[(k, bytes("new", &a(), k))], &[], now() + chrono::Duration::seconds(5), &Versions::default()).unwrap();
            assert_eq!(fs.paths().iter().filter(|p| stem(p)).count(), 2, "{how}: the snapshot's and the copy's: {:#?}", rep.lines);
            assert_eq!(fs.get(&cur_file(&l, &a(), k)).unwrap(), bytes("new", &a(), k), "{how}: then brought in line");
        }
        let (fs, l) = seeded();
        assert_eq!(pull_all(&fs, &l, now()).unwrap().failures, 0);
        let copy = cur_file(&l, &a(), k);
        fs.fail_reads_under(&copy);
        let rep = save_profile(&fs, &l, &SaveTarget::Game(a()), &[(k, bytes("new", &a(), k))], &[], now() + chrono::Duration::seconds(5), &Versions::default()).unwrap();
        assert!(rep.failures > 0, "an unreadable copy is not overwritten: {:#?}", rep.lines);
        fs.clear_failures();
        assert_ne!(fs.get(&copy).unwrap(), bytes("new", &a(), k), "the copy is left as it was");
    }

    // Task 8: a copy whose account has no game folder on this device (the phone's copy on
    // the desktop, the PC's on the phone) copied to this device's accounts.

    /// The phone account's copy only, and the PC client's account of the same game
    /// account (same id): nothing of the phone's game folder is there.
    fn phone_copy_and_pc() -> (MemFs, Layout) {
        let fs = MemFs::new();
        let l = layout();
        for k in FileKind::ALL {
            fs.put(&game_file(&l, &pc_a(), k), &bytes("game", &pc_a(), k));
            fs.put(&cur_file(&l, &a(), k), &bytes("phone", &a(), k));
        }
        fs.put(&norm(&crate::synced::record_path(&crate::synced::SYNCED, &l, &a())), b"phone's record");
        (fs, l)
    }

    /// Everything under `a`'s copy folder, as it is.
    fn copy_folder(fs: &MemFs, l: &Layout, a: &AccountId) -> Vec<(String, Option<Vec<u8>>)> {
        let dir = format!("{}/", norm(&l.current_copies(a)));
        snapshot(fs).into_iter().filter(|(p, _)| p.starts_with(&dir)).collect()
    }

    /// The phone's copy goes to the PC entry of the same game account: its files are the
    /// copy's, its preferences2.dat keeps the PC's name, the PC's files are backed up
    /// whole first, and the phone's copy and its record are left exactly as they were.
    #[test]
    fn push_pc_from_a_phone_copy_to_the_same_account() {
        let (fs, l) = phone_copy_and_pc();
        let before = copy_folder(&fs, &l, &a());
        let rep = push_pc(&fs, &l, &PushSource::From(a()), &[pc_a()], Kind::ALL, now(), &crate::Versions::default()).unwrap();
        assert_eq!(rep.op_failures(), 0, "{:#?}", rep.lines);
        for k in [FileKind::EntrySwaps, FileKind::EntrySwapsAlt] {
            assert_eq!(fs.get(&game_file(&l, &pc_a(), k)).unwrap(), bytes("phone", &a(), k), "{k:?}");
        }
        assert_eq!(fs.get(&game_file(&l, &pc_a(), FileKind::Preferences2)).unwrap(), moved("phone", &a(), "game", &pc_a()));
        assert_eq!(name_of(&fs.get(&game_file(&l, &pc_a(), FileKind::Preferences2)).unwrap()), Some(format!("game:{}", pc_a().key())));
        assert_eq!(count_under(&fs, &backups(&pc_a())), 3, "a full snapshot of the PC's files first");
        assert_eq!(count_under(&fs, &backups(&a())), 0, "the source is not backed up: nothing of it is written");
        assert_eq!(copy_folder(&fs, &l, &a()), before, "the phone's copy and its synced.txt are untouched");
    }

    /// A file of the PC's in another version than the phone's copy is left as it is
    /// (accepted or not); the other files are copied.
    #[test]
    fn push_pc_from_a_phone_copy_keeps_the_version_rule() {
        let (fs, l) = phone_copy_and_pc();
        let theirs = in_version(FileKind::EntrySwaps, &bytes("game", &pc_a(), FileKind::EntrySwaps), "2");
        fs.put(&game_file(&l, &pc_a(), FileKind::EntrySwaps), &theirs);
        let rep = push_pc(&fs, &l, &PushSource::From(a()), &[pc_a()], Kind::ALL, now(), &accepting(&[(crate::Format::Swaps, "2")])).unwrap();
        assert_eq!(fail_texts(&rep), [format!("{}: entryswaps.dat not copied: the game's is version 2; the copy is version 1", pc_a().key())]);
        assert_eq!(fs.get(&game_file(&l, &pc_a(), FileKind::EntrySwaps)).unwrap(), theirs);
        assert_eq!(fs.get(&game_file(&l, &pc_a(), FileKind::EntrySwapsAlt)).unwrap(), bytes("phone", &a(), FileKind::EntrySwapsAlt));
    }

    /// The change check of a copy from a copy compares with the copy, which is what the
    /// push writes: on the phone (no PC client) the PC's copy against a phone account
    /// changed since its last sync, and the phone's copy on the desktop.
    #[test]
    fn copy_conflicts_from_a_copy_compare_with_the_copy() {
        let k = FileKind::EntrySwaps;
        let (fs, mut l) = seeded();
        seed_current(&fs, &l, "cur");
        assert_eq!(pull_account(&fs, &l, &a(), now()).unwrap().failures, 0);
        fs.put(&game_file(&l, &a(), k), b"1\nplayed\n");
        // The phone: no PC client, the PC account's copy is the source.
        l.pc_users = None;
        let want = vec![conflict(a(), k, Side::Game)];
        assert_eq!(copy_conflicts(&fs, &l, &pc_a(), &[a()], Kind::ALL, &crate::Versions::default(), true).unwrap().conflicts, want);
        // The copy holding what the game has now: nothing is lost.
        fs.put(&cur_file(&l, &pc_a(), k), b"1\nplayed\n");
        assert!(copy_conflicts(&fs, &l, &pc_a(), &[a()], Kind::ALL, &crate::Versions::default(), true).unwrap().is_empty());
        // The push from it is the same push.
        fs.put(&game_file(&l, &a(), k), b"1\nplayed again\n");
        let rep = push(&fs, &l, &PushSource::From(pc_a()), &[a()], &[k.into()], now() + chrono::Duration::minutes(1), &crate::Versions::default()).unwrap();
        assert_eq!(rep.op_failures(), 0, "{:#?}", rep.lines);
        assert_eq!(fs.get(&game_file(&l, &a(), k)).unwrap(), b"1\nplayed\n");
    }

    /// One status row per kind of each account, in `Kind::ALL` order, each with its files
    /// by name: none when missing, an error when they couldn't be checked; every file in
    /// one batch.
    #[test]
    fn status_rows_one_per_kind_in_order() {
        let (fs, l) = seeded();
        fs.remove(&game_file(&l, &a(), FileKind::EntrySwapsAlt));
        fs.fail_reads_under(&game_file(&l, &b(), FileKind::Preferences2));
        let counted = crate::fs::counting::Counting::new(fs);
        let rows = status_for(&counted, &l, &[a(), b()]);
        assert_eq!(counted.of("stat_many"), 1, "{:?}", counted.calls());
        // Each file's name and size; `Err` when not checked.
        type Files = Result<Vec<(String, u64)>, ()>;
        let got: Vec<(AccountId, Kind, Files)> = rows
            .into_iter()
            .map(|r| (r.account, r.kind, r.info.map(|v| v.into_iter().map(|(n, i)| (n.to_string(), i.size)).collect()).map_err(|_| ())))
            .collect();
        let file = |acct: &AccountId, k: FileKind| Ok(vec![(k.file_name().to_string(), bytes("game", acct, k).len() as u64)]);
        let want = vec![
            (a(), Kind::File(FileKind::EntrySwaps), file(&a(), FileKind::EntrySwaps)),
            (a(), Kind::File(FileKind::EntrySwapsAlt), Ok(vec![])),
            (a(), Kind::File(FileKind::Preferences2), file(&a(), FileKind::Preferences2)),
            (a(), Kind::Highlights, Ok(vec![])),
            (b(), Kind::File(FileKind::EntrySwaps), file(&b(), FileKind::EntrySwaps)),
            (b(), Kind::File(FileKind::EntrySwapsAlt), file(&b(), FileKind::EntrySwapsAlt)),
            (b(), Kind::File(FileKind::Preferences2), Err(())),
            (b(), Kind::Highlights, Ok(vec![])),
        ];
        assert_eq!(got, want);
    }

    /// A one-file kind's name is carried whether its file is there or not (a missing one is
    /// told as a skip where it is read); a folder's are the files listed there, and a folder
    /// that can't be listed is an error naming it.
    #[test]
    fn the_names_an_operation_carries() {
        fn json(n: &str) -> bool {
            n.ends_with(".json")
        }
        const TST: Shape = Shape::Folder { dir: "Tst", accepts: json };
        let fs = MemFs::new();
        let dir = Path::new("/acct");
        let one = Shape::One("entryswaps.dat");
        let names = |shape: &Shape| names_of(&fs, shape, dir).map_err(|(p, _)| p);
        let rels = |n: &[&str]| n.iter().map(|n| RelName::new(n).unwrap()).collect::<Vec<_>>();
        assert_eq!(names(&one), Ok(rels(&["entryswaps.dat"])), "missing: still carried");
        assert_eq!(names(&TST), Ok(vec![]), "a missing folder has none");
        fs.put("/acct/entryswaps.dat", b"1\n");
        fs.put("/acct/Tst/b.json", b"{}");
        fs.put("/acct/Tst/a.json", b"{}");
        fs.put("/acct/Tst/notes.txt", b"x");
        assert_eq!(names(&one), Ok(rels(&["entryswaps.dat"])));
        assert_eq!(names(&TST), Ok(rels(&["Tst/a.json", "Tst/b.json"])));
        fs.fail_reads_under("/acct/Tst");
        assert_eq!(names(&TST), Err(dir.join("Tst")), "an unlisted folder is an error");
    }

    /// Report texts, pinned byte for byte before the operations moved to `Kind` (Task 2.4).
    mod golden {
        use super::*;
        use crate::restore::{restore_kinds_to_game, restore_to_game};

        /// Every line of `r` (`+` fine, `-` failed) and its counters, or why it was refused;
        /// a path's `\\` (a Windows host's) as `/`, so the text is the same on every host.
        fn told(r: Result<Report, Refused>) -> String {
            let text = match r {
                Err(why) => format!("refused: {why}\n"),
                Ok(rep) => {
                    let mut s: String = rep.lines.iter().map(|x| format!("{} {}\n", if x.ok { '+' } else { '-' }, x.text)).collect();
                    s.push_str(&format!("failures {} prune {} record {}\n", rep.failures, rep.prune_failures, rep.record_failures));
                    s
                }
            };
            text.replace('\\', "/")
        }

        fn minutes(n: i64) -> DateTime<Utc> {
            now() + chrono::Duration::minutes(n)
        }

        fn none() -> Versions {
            Versions::default()
        }

        /// A pull: copied, unchanged, skipped, mid-write and damaged files, an edited copy
        /// backed up first, a file that can't be read.
        #[test]
        fn pull_reports_read_as_before() {
            let (fs, l) = seeded();
            seed_current(&fs, &l, "cur");
            let mut got = String::new();
            for acct in [a(), b(), c()] {
                got += &told(pull_account(&fs, &l, &acct, now()));
            }
            // Again: nothing changed.
            got += &told(pull_account(&fs, &l, &a(), minutes(1)));
            // a: its copy of entryswaps.dat edited, the game's changed; entryswapsalt.dat gone
            // from the game. b: preferences2.dat cut short (game running, then closed). c:
            // entryswaps.dat can't be read.
            fs.put(&cur_file(&l, &a(), FileKind::EntrySwaps), b"1\nedited copy\n");
            fs.put(&game_file(&l, &a(), FileKind::EntrySwaps), b"1\nplayed\n");
            fs.remove(&game_file(&l, &a(), FileKind::EntrySwapsAlt));
            got += &told(pull_account(&fs, &l, &a(), minutes(2)));
            fs.put(&game_file(&l, &b(), FileKind::Preferences2), &short_prefs("game", &b()));
            fs.put(&game_file(&l, &b(), FileKind::EntrySwapsAlt), b"1\nno newline");
            fs.set_running(true);
            got += &told(pull_account(&fs, &l, &b(), minutes(3)));
            fs.set_running(false);
            got += &told(pull_account(&fs, &l, &b(), minutes(4)));
            fs.fail_reads_under(&game_file(&l, &c(), FileKind::EntrySwaps));
            got += &told(pull_account(&fs, &l, &c(), minutes(5)));
            let want = concat!(
                "+ u0-5555555555555555555: entryswaps.dat -> current/u0-5555555555555555555/\n",
                "+ u0-5555555555555555555: entryswapsalt.dat -> current/u0-5555555555555555555/\n",
                "+ u0-5555555555555555555: preferences2.dat -> current/u0-5555555555555555555/\n",
                "failures 0 prune 0 record 0\n",
                "+ u0-1234567890123456789: entryswaps.dat -> current/u0-1234567890123456789/\n",
                "+ u0-1234567890123456789: entryswapsalt.dat -> current/u0-1234567890123456789/\n",
                "+ u0-1234567890123456789: preferences2.dat -> current/u0-1234567890123456789/\n",
                "failures 0 prune 0 record 0\n",
                "+ u10-12222222222222222222: entryswaps.dat -> current/u10-12222222222222222222/\n",
                "+ u10-12222222222222222222: entryswapsalt.dat -> current/u10-12222222222222222222/\n",
                "+ u10-12222222222222222222: preferences2.dat -> current/u10-12222222222222222222/\n",
                "failures 0 prune 0 record 0\n",
                "+ Unchanged: entryswaps.dat in current/u0-5555555555555555555/\n",
                "+ Unchanged: entryswapsalt.dat in current/u0-5555555555555555555/\n",
                "+ Unchanged: preferences2.dat in current/u0-5555555555555555555/\n",
                "failures 0 prune 0 record 0\n",
                "+ Backup: osrs_backups/u0-5555555555555555555/2026-12-03_10-02-00Z/entryswaps.dat\n",
                "+ u0-5555555555555555555: entryswaps.dat -> current/u0-5555555555555555555/\n",
                "+ u0-5555555555555555555: no entryswapsalt.dat (skipped)\n",
                "+ Unchanged: preferences2.dat in current/u0-5555555555555555555/\n",
                "failures 0 prune 0 record 0\n",
                "+ Unchanged: entryswaps.dat in current/u0-1234567890123456789/\n",
                "- u0-1234567890123456789: entryswapsalt.dat not copied: the game file looked mid-write (it is cut short: it does not end in a newline). Try again after closing the game.\n",
                "- u0-1234567890123456789: preferences2.dat not copied: the game file looked mid-write (it is cut short: file truncated at offset 6345). Try again after closing the game.\n",
                "failures 2 prune 0 record 0\n",
                "+ Unchanged: entryswaps.dat in current/u0-1234567890123456789/\n",
                "+ u0-1234567890123456789: entryswapsalt.dat -> current/u0-1234567890123456789/\n",
                "- u0-1234567890123456789: preferences2.dat not copied: the game file is damaged (it is cut short: file truncated at offset 6345). Your copy is kept as it was.\n",
                "failures 1 prune 0 record 0\n",
                "- Could not read /data/user/10/com.jagex.oldscape.android/files/Old School Runescape/users/12222222222222222222/entryswaps.dat: MemFs: stat blocked\n",
                "+ Unchanged: entryswapsalt.dat in current/u10-12222222222222222222/\n",
                "+ Unchanged: preferences2.dat in current/u10-12222222222222222222/\n",
                "failures 1 prune 0 record 0\n",
            );
            assert_eq!(got, want, "\n{got}");
        }

        /// Pushes: each to itself and from one account, new files, skipped ones, a missing
        /// copy, a version refused, a damaged copy, the PC.
        #[test]
        fn push_reports_read_as_before() {
            let (fs, l) = seeded();
            seed_current(&fs, &l, "cur");
            let mut got = String::new();
            for acct in [a(), b(), c()] {
                got += &told(pull_account(&fs, &l, &acct, now()));
            }
            // a's game lacks entryswapsalt.dat, its copy has it: created. b's game lacks
            // entryswapsalt.dat and so does its copy: skipped. c's copy lacks entryswaps.dat,
            // its game has it: a failed line.
            fs.remove(&game_file(&l, &a(), FileKind::EntrySwapsAlt));
            fs.remove(&game_file(&l, &b(), FileKind::EntrySwapsAlt));
            fs.remove(&cur_file(&l, &b(), FileKind::EntrySwapsAlt));
            fs.remove(&cur_file(&l, &c(), FileKind::EntrySwaps));
            fs.put(&cur_file(&l, &a(), FileKind::EntrySwaps), b"1\nmine\n");
            got += &told(push(&fs, &l, &PushSource::Each, &[a(), b(), c()], Kind::ALL, minutes(1), &none()));
            // From a to b and c, one kind and all; c's game entryswaps.dat in version 2.
            fs.put(&game_file(&l, &c(), FileKind::EntrySwaps), b"2\ntheirs\n");
            got += &told(push(&fs, &l, &PushSource::From(a()), &[b(), c()], Kind::ALL, minutes(2), &none()));
            got += &told(push(&fs, &l, &PushSource::From(a()), &[b()], &[FileKind::EntrySwaps.into()], minutes(3), &none()));
            // A damaged copy stops its target.
            fs.put(&cur_file(&l, &b(), FileKind::EntrySwaps), b"x\n");
            got += &told(push(&fs, &l, &PushSource::Each, &[b()], Kind::ALL, minutes(4), &none()));
            // The PC, from a phone account; a target that isn't there.
            got += &told(push_pc(&fs, &l, &PushSource::From(a()), &[pc_a()], Kind::ALL, minutes(5), &none()));
            got += &told(push(&fs, &l, &PushSource::Each, &[AccountId::new(Place::U0, "99")], Kind::ALL, minutes(6), &none()));
            let want = concat!(
                "+ u0-5555555555555555555: entryswaps.dat -> current/u0-5555555555555555555/\n",
                "+ u0-5555555555555555555: entryswapsalt.dat -> current/u0-5555555555555555555/\n",
                "+ u0-5555555555555555555: preferences2.dat -> current/u0-5555555555555555555/\n",
                "failures 0 prune 0 record 0\n",
                "+ u0-1234567890123456789: entryswaps.dat -> current/u0-1234567890123456789/\n",
                "+ u0-1234567890123456789: entryswapsalt.dat -> current/u0-1234567890123456789/\n",
                "+ u0-1234567890123456789: preferences2.dat -> current/u0-1234567890123456789/\n",
                "failures 0 prune 0 record 0\n",
                "+ u10-12222222222222222222: entryswaps.dat -> current/u10-12222222222222222222/\n",
                "+ u10-12222222222222222222: entryswapsalt.dat -> current/u10-12222222222222222222/\n",
                "+ u10-12222222222222222222: preferences2.dat -> current/u10-12222222222222222222/\n",
                "failures 0 prune 0 record 0\n",
                "+ Backup: osrs_backups/u0-5555555555555555555/2026-12-03_10-01-00Z/entryswaps.dat\n",
                "+ Backup: osrs_backups/u0-5555555555555555555/2026-12-03_10-01-00Z/preferences2.dat\n",
                "+ u0-5555555555555555555's settings -> u0-5555555555555555555: entryswaps.dat\n",
                "+ u0-5555555555555555555's settings -> u0-5555555555555555555: entryswapsalt.dat (new file)\n",
                "+ Unchanged: preferences2.dat in u0-5555555555555555555 client\n",
                "+ Unchanged: entryswaps.dat in u0-1234567890123456789 client\n",
                "+ u0-1234567890123456789: no entryswapsalt.dat (skipped)\n",
                "+ Unchanged: preferences2.dat in u0-1234567890123456789 client\n",
                "- u10-12222222222222222222: entryswaps.dat not copied: there is no copy /storage/emulated/0/Documents/bankstander/current/u10-12222222222222222222/entryswaps.dat to copy from, so the game's own is kept\n",
                "+ Unchanged: entryswapsalt.dat in u10-12222222222222222222 client\n",
                "+ Unchanged: preferences2.dat in u10-12222222222222222222 client\n",
                "failures 1 prune 0 record 0\n",
                "+ Backup: osrs_backups/u0-1234567890123456789/2026-12-03_10-02-00Z/entryswaps.dat\n",
                "+ Backup: osrs_backups/u0-1234567890123456789/2026-12-03_10-02-00Z/preferences2.dat\n",
                "+ u0-5555555555555555555's settings -> u0-1234567890123456789: entryswaps.dat\n",
                "+ u0-5555555555555555555's settings -> u0-1234567890123456789: entryswapsalt.dat (new file)\n",
                "+ Unchanged: preferences2.dat in u0-1234567890123456789 client\n",
                "- u10-12222222222222222222: entryswaps.dat not copied: the game's is version 2, not accepted for editing yet\n",
                "+ Backup: osrs_backups/u10-12222222222222222222/2026-12-03_10-02-00Z/entryswaps.dat\n",
                "+ Backup: osrs_backups/u10-12222222222222222222/2026-12-03_10-02-00Z/entryswapsalt.dat\n",
                "+ Backup: osrs_backups/u10-12222222222222222222/2026-12-03_10-02-00Z/preferences2.dat\n",
                "+ u0-5555555555555555555's settings -> u10-12222222222222222222: entryswapsalt.dat\n",
                "+ Unchanged: preferences2.dat in u10-12222222222222222222 client\n",
                "failures 1 prune 0 record 0\n",
                "+ Unchanged: entryswaps.dat in u0-1234567890123456789 client\n",
                "failures 0 prune 0 record 0\n",
                "- u0-1234567890123456789: nothing copied: the copy /storage/emulated/0/Documents/bankstander/current/u0-1234567890123456789/entryswaps.dat looks damaged (its first line is not a version number)\n",
                "failures 1 prune 0 record 0\n",
                "+ Backup: osrs_backups/pc-5555555555555555555/2026-12-03_10-05-00Z/entryswaps.dat\n",
                "+ Backup: osrs_backups/pc-5555555555555555555/2026-12-03_10-05-00Z/entryswapsalt.dat\n",
                "+ Backup: osrs_backups/pc-5555555555555555555/2026-12-03_10-05-00Z/preferences2.dat\n",
                "+ u0-5555555555555555555's settings -> pc-5555555555555555555: entryswaps.dat\n",
                "+ u0-5555555555555555555's settings -> pc-5555555555555555555: entryswapsalt.dat\n",
                "+ Unchanged: preferences2.dat in pc-5555555555555555555 client\n",
                "failures 0 prune 0 record 0\n",
                "refused: Account u0-99 is not in the game on this device; log in with it once first\n",
            );
            assert_eq!(got, want, "\n{got}");
        }

        /// Restores: a whole set, one kind of it, an old set of one file, a damaged backup,
        /// a version refused; and a save to the game.
        #[test]
        fn restore_reports_read_as_before() {
            let (fs, l) = seeded();
            seed_current(&fs, &l, "cur");
            let mut got = String::new();
            got += &told(pull_account(&fs, &l, &a(), now()));
            got += &told(back_up_now(&fs, &l, &a(), minutes(1)));
            for k in FileKind::ALL {
                fs.put(&game_file(&l, &a(), k), &bytes("later", &a(), k));
            }
            let sets = crate::backup::list_backups(&fs, &l, &a());
            let set = sets[0].clone();
            got += &told(restore_to_game(&fs, &l, &a(), &set, minutes(2), &none()));
            fs.put(&game_file(&l, &a(), FileKind::EntrySwaps), b"1\nagain\n");
            got += &told(restore_kinds_to_game(&fs, &l, &a(), &set, &[FileKind::EntrySwaps.into()], minutes(3), &none()));
            got += &told(restore_kinds_to_game(&fs, &l, &a(), &set, &[], minutes(4), &none()));
            // An old set holding entryswapsalt.dat alone.
            let old = l.backup_dir_for(&a()).join("2026-11-01_10-00-00Z");
            fs.put(&norm(&old.join("entryswapsalt.dat")), b"1\nold alt\n");
            fs.put(&norm(&old.join(crate::fs::SET_COMPLETE)), b"");
            let old_set = crate::backup::list_backups(&fs, &l, &a()).into_iter().find(|s| s.dir == old).unwrap();
            got += &told(restore_to_game(&fs, &l, &a(), &old_set, minutes(5), &none()));
            // A damaged backup, then a game file in version 2.
            fs.put(&norm(&old.join("entryswapsalt.dat")), b"");
            got += &told(restore_to_game(&fs, &l, &a(), &old_set, minutes(6), &none()));
            fs.put(&norm(&old.join("entryswapsalt.dat")), b"1\nold alt\n");
            fs.put(&game_file(&l, &a(), FileKind::EntrySwapsAlt), b"2\nnewer\n");
            got += &told(restore_to_game(&fs, &l, &a(), &old_set, minutes(7), &none()));
            // A save to the game: one file changed, one the same.
            let saves = [(FileKind::EntrySwaps, b"1\nsaved\n".to_vec()), (FileKind::Preferences2, fs.get(&game_file(&l, &a(), FileKind::Preferences2)).unwrap())];
            got += &told(save_profile(&fs, &l, &SaveTarget::Game(a()), &saves, &[], minutes(8), &none()));
            let want = concat!(
                "+ u0-5555555555555555555: entryswaps.dat -> current/u0-5555555555555555555/\n",
                "+ u0-5555555555555555555: entryswapsalt.dat -> current/u0-5555555555555555555/\n",
                "+ u0-5555555555555555555: preferences2.dat -> current/u0-5555555555555555555/\n",
                "failures 0 prune 0 record 0\n",
                "+ Backup: osrs_backups/u0-5555555555555555555/2026-12-03_10-01-00Z/entryswaps.dat\n",
                "+ Backup: osrs_backups/u0-5555555555555555555/2026-12-03_10-01-00Z/entryswapsalt.dat\n",
                "+ Backup: osrs_backups/u0-5555555555555555555/2026-12-03_10-01-00Z/preferences2.dat\n",
                "failures 0 prune 0 record 0\n",
                "+ Backup: osrs_backups/u0-5555555555555555555/2026-12-03_10-02-00Z/entryswaps.dat\n",
                "+ Backup: osrs_backups/u0-5555555555555555555/2026-12-03_10-02-00Z/entryswapsalt.dat\n",
                "+ Backup: osrs_backups/u0-5555555555555555555/2026-12-03_10-02-00Z/preferences2.dat\n",
                "+ osrs_backups/u0-5555555555555555555/2026-12-03_10-01-00Z/entryswaps.dat -> u0-5555555555555555555: entryswaps.dat\n",
                "+ osrs_backups/u0-5555555555555555555/2026-12-03_10-01-00Z/entryswaps.dat -> current/u0-5555555555555555555/entryswaps.dat\n",
                "+ osrs_backups/u0-5555555555555555555/2026-12-03_10-01-00Z/entryswapsalt.dat -> u0-5555555555555555555: entryswapsalt.dat\n",
                "+ osrs_backups/u0-5555555555555555555/2026-12-03_10-01-00Z/entryswapsalt.dat -> current/u0-5555555555555555555/entryswapsalt.dat\n",
                "+ osrs_backups/u0-5555555555555555555/2026-12-03_10-01-00Z/preferences2.dat -> u0-5555555555555555555: preferences2.dat\n",
                "+ osrs_backups/u0-5555555555555555555/2026-12-03_10-01-00Z/preferences2.dat -> current/u0-5555555555555555555/preferences2.dat\n",
                "failures 0 prune 0 record 0\n",
                "+ Backup: osrs_backups/u0-5555555555555555555/2026-12-03_10-03-00Z/entryswaps.dat\n",
                "+ Backup: osrs_backups/u0-5555555555555555555/2026-12-03_10-03-00Z/entryswapsalt.dat\n",
                "+ Backup: osrs_backups/u0-5555555555555555555/2026-12-03_10-03-00Z/preferences2.dat\n",
                "+ osrs_backups/u0-5555555555555555555/2026-12-03_10-01-00Z/entryswaps.dat -> u0-5555555555555555555: entryswaps.dat\n",
                "+ osrs_backups/u0-5555555555555555555/2026-12-03_10-01-00Z/entryswaps.dat -> current/u0-5555555555555555555/entryswaps.dat\n",
                "failures 0 prune 0 record 0\n",
                "refused: No file of the backup set was chosen; nothing restored\n",
                "+ Backup: osrs_backups/u0-5555555555555555555/2026-12-03_10-05-00Z/entryswaps.dat\n",
                "+ Backup: osrs_backups/u0-5555555555555555555/2026-12-03_10-05-00Z/entryswapsalt.dat\n",
                "+ Backup: osrs_backups/u0-5555555555555555555/2026-12-03_10-05-00Z/preferences2.dat\n",
                "+ osrs_backups/u0-5555555555555555555/2026-11-01_10-00-00Z/entryswapsalt.dat -> u0-5555555555555555555: entryswapsalt.dat\n",
                "+ osrs_backups/u0-5555555555555555555/2026-11-01_10-00-00Z/entryswapsalt.dat -> current/u0-5555555555555555555/entryswapsalt.dat\n",
                "failures 0 prune 0 record 0\n",
                "- /storage/emulated/0/Documents/bankstander/osrs_backups/u0-5555555555555555555/2026-11-01_10-00-00Z/entryswapsalt.dat looks damaged (it is empty); nothing restored\n",
                "failures 1 prune 0 record 0\n",
                "- The game's /data/user/0/com.jagex.oldscape.android/files/Old School Runescape/users/5555555555555555555/entryswapsalt.dat is version 2, not accepted for editing yet; nothing restored\n",
                "failures 1 prune 0 record 0\n",
                "+ Backup: osrs_backups/u0-5555555555555555555/2026-12-03_10-08-00Z/entryswaps.dat\n",
                "+ Backup: osrs_backups/u0-5555555555555555555/2026-12-03_10-08-00Z/entryswapsalt.dat\n",
                "+ Backup: osrs_backups/u0-5555555555555555555/2026-12-03_10-08-00Z/preferences2.dat\n",
                "+ edited entryswaps.dat -> u0-5555555555555555555: entryswaps.dat\n",
                "+ edited entryswaps.dat -> current/u0-5555555555555555555/entryswaps.dat\n",
                "+ Unchanged: preferences2.dat\n",
                "failures 0 prune 0 record 0\n",
            );
            assert_eq!(got, want, "\n{got}");
        }
    }

    /// Task 3.4: the operations mirror an account's Highlights folder, file by file.
    mod mirror {
        use super::*;
        use crate::backup::BackupSet;

        const X: &[u8] = br#"{"6":["2|Man|Talk"]}"#;
        const Y: &[u8] = br#"{"7":["1|Goblin|Attack"]}"#;
        const Z: &[u8] = br#"{"8":["3|Cow|Attack"]}"#;
        const CUT: &[u8] = br#"{"6":["2|Man"#;
        const GROUPS: &str = "groups_hl.json";
        const THL: &str = "50_50_thl.json";
        const THL2: &str = "1_2_thl.json";

        fn game_dir(l: &Layout, a: &AccountId) -> String {
            format!("{}/Highlights", norm(&a.base(l).unwrap()))
        }

        fn game_hl(l: &Layout, a: &AccountId, name: &str) -> String {
            format!("{}/{name}", game_dir(l, a))
        }

        /// The files of a folder, by name.
        fn files_in(fs: &MemFs, dir: &str) -> Vec<(String, Vec<u8>)> {
            let prefix = format!("{dir}/");
            fs.paths().into_iter().filter_map(|p| Some((p.strip_prefix(&prefix)?.to_string(), fs.get(&p)?))).filter(|(n, _)| !n.contains('/')).collect()
        }

        fn game_set(fs: &MemFs, l: &Layout, a: &AccountId) -> Vec<(String, Vec<u8>)> {
            files_in(fs, &game_dir(l, a))
        }

        fn copy_set(fs: &MemFs, l: &Layout, a: &AccountId) -> Vec<(String, Vec<u8>)> {
            files_in(fs, &format!("{}/Highlights", norm(&l.current_copies(a))))
        }

        fn set_of(files: &[(&str, &[u8])]) -> Vec<(String, Vec<u8>)> {
            let mut v: Vec<(String, Vec<u8>)> = files.iter().map(|(n, d)| (n.to_string(), d.to_vec())).collect();
            v.sort();
            v
        }

        fn texts(rep: &Report) -> Vec<String> {
            rep.lines.iter().map(|l| l.text.clone()).collect()
        }

        /// The app's Copy: the source's game files pulled to its copies, then pushed.
        fn copy(fs: &dyn Fs, l: &Layout, from: &AccountId, to: &[AccountId]) -> Result<Report, Refused> {
            let mut rep = pull_account(fs, l, from, now())?;
            rep.append(push(fs, l, &PushSource::From(from.clone()), to, Kind::ALL, now(), &crate::Versions::default())?);
            Ok(rep)
        }

        fn push_each(fs: &dyn Fs, l: &Layout, to: &[AccountId]) -> Result<Report, Refused> {
            push(fs, l, &PushSource::Each, to, Kind::ALL, now(), &crate::Versions::default())
        }

        fn newest_set(fs: &MemFs, l: &Layout, a: &AccountId) -> BackupSet {
            crate::backup::list_backups(fs, l, a).into_iter().next().expect("a backup set")
        }

        fn restore(fs: &dyn Fs, l: &Layout, a: &AccountId, set: &BackupSet) -> Result<Report, Refused> {
            crate::restore::restore_to_game(fs, l, a, set, now(), &crate::Versions::default())
        }

        /// Every game file removed so far was, as it went, in a backup set of its
        /// account renamed into place (complete, not a temporary folder) with equal bytes.
        fn every_removal_backed_up(fs: &MemFs, l: &Layout, accts: &[AccountId]) -> usize {
            let mut checked = 0;
            for (paths, then) in fs.game_removals() {
                for p in paths {
                    let Some(a) = accts.iter().find(|a| p.starts_with(&format!("{}/", game_dir(l, a)))) else { continue };
                    let name = p.rsplit('/').next().unwrap();
                    let data = then.get(&p).unwrap_or_else(|| panic!("{p}: removed while not there"));
                    let backups = norm(&l.backup_dir_for(a));
                    let held = then.iter().any(|(k, d)| {
                        let Some(set) = k.strip_prefix(&format!("{backups}/")).and_then(|r| r.strip_suffix(&format!("/Highlights/{name}"))) else { return false };
                        d == data && !set.contains('/') && crate::backup::parse_backup_folder(set).is_some() && then.contains_key(&format!("{backups}/{set}/{}", crate::fs::SET_COMPLETE))
                    });
                    assert!(held, "{p} removed without a backup set holding it");
                    checked += 1;
                }
            }
            checked
        }

        /// Copy A to B: B's Highlights become A's, file for file (B's own one A lacks is
        /// removed, after a backup set holds it), and the folder kind is backed up whole.
        #[test]
        fn copy_replaces_target_set_after_backup() {
            let (fs, l) = seeded();
            fs.put(&game_hl(&l, &a(), GROUPS), X);
            fs.put(&game_hl(&l, &a(), THL), Y);
            fs.put(&game_hl(&l, &b(), GROUPS), Z);
            fs.put(&game_hl(&l, &b(), THL2), Z);
            let rep = copy(&fs, &l, &a(), &[b()]).unwrap();
            assert_eq!(rep.failures, 0, "{:#?}", texts(&rep));
            assert_eq!(game_set(&fs, &l, &b()), set_of(&[(GROUPS, X), (THL, Y)]));
            let set = newest_set(&fs, &l, &b());
            assert!(set.recorded.contains(&Kind::Highlights), "{set:?}");
            let held: Vec<String> = set.files.iter().filter(|f| f.kind == Kind::Highlights).map(|f| f.name.to_string()).collect();
            assert_eq!(held, vec![format!("Highlights/{THL2}"), format!("Highlights/{GROUPS}")].into_iter().collect::<std::collections::BTreeSet<_>>().into_iter().collect::<Vec<_>>());
            assert!(texts(&rep).iter().any(|t| t.ends_with(&format!("Highlights/{THL2} removed"))), "{:#?}", texts(&rep));
            assert_eq!(every_removal_backed_up(&fs, &l, &[b()]), 1);
        }

        /// No game file is removed unless a backup set renamed into place holds its bytes:
        /// whether Copy, push or restore removes it.
        #[test]
        fn never_removes_a_game_file_without_a_backup() {
            let (fs, l) = seeded();
            fs.put(&game_hl(&l, &a(), GROUPS), X);
            fs.put(&game_hl(&l, &b(), THL), Y);
            fs.put(&game_hl(&l, &c(), THL2), Z);
            back_up_now(&fs, &l, &a(), now()).unwrap();
            copy(&fs, &l, &a(), &[b(), c()]).unwrap();
            // Pushed to itself, from a copy that lost a file.
            fs.put(&game_hl(&l, &b(), THL2), Z);
            pull_account(&fs, &l, &b(), now()).unwrap();
            fs.remove(&format!("{}/Highlights/{THL2}", norm(&l.current_copies(&b()))));
            push_each(&fs, &l, &[b()]).unwrap();
            assert!(fs.get(&game_hl(&l, &b(), THL2)).is_none());
            // And restored to a set that holds less.
            let older = newest_set(&fs, &l, &a());
            fs.put(&game_hl(&l, &a(), THL), Y);
            restore(&fs, &l, &a(), &older).unwrap();
            assert!(fs.get(&game_hl(&l, &a(), THL)).is_none());
            assert_eq!(every_removal_backed_up(&fs, &l, &[a(), b(), c()]), 4);
        }

        /// `MemFs` whose first `list_entries` of `dir` fails (not as missing): a folder that
        /// can't be listed once, then can (its batch listing, `list_entries_many`, goes
        /// through). Everything else as `MemFs` does it, removals of game files too.
        struct FailFirstListing {
            fs: MemFs,
            dir: String,
            failed: std::sync::atomic::AtomicBool,
        }

        impl FailFirstListing {
            fn new(fs: MemFs, dir: String) -> Self {
                FailFirstListing { fs, dir, failed: Default::default() }
            }
            fn failed(&self) -> bool {
                self.failed.load(std::sync::atomic::Ordering::Relaxed)
            }
        }

        impl Fs for FailFirstListing {
            fn read(&self, p: &Path) -> io::Result<Vec<u8>> { self.fs.read(p) }
            fn write(&self, p: &Path, d: &[u8]) -> io::Result<()> { self.fs.write(p, d) }
            fn info(&self, p: &Path) -> io::Result<Option<crate::FileInfo>> { self.fs.info(p) }
            fn stat_many(&self, paths: &[PathBuf]) -> Vec<io::Result<Option<crate::FileInfo>>> { self.fs.stat_many(paths) }
            fn is_dir(&self, p: &Path) -> io::Result<bool> { self.fs.is_dir(p) }
            fn create_dir_all(&self, p: &Path) -> io::Result<()> { self.fs.create_dir_all(p) }
            fn create_dir(&self, p: &Path) -> io::Result<()> { self.fs.create_dir(p) }
            fn create_game_dir(&self, p: &Path) -> io::Result<()> { self.fs.create_game_dir(p) }
            fn remove_game_files(&self, paths: &[PathBuf]) -> Vec<io::Result<()>> { self.fs.remove_game_files(paths) }
            fn read_many(&self, paths: &[PathBuf]) -> Vec<io::Result<Vec<u8>>> { self.fs.read_many(paths) }
            fn list_entries_many(&self, dirs: &[PathBuf]) -> Vec<io::Result<Vec<crate::Entry>>> { self.fs.list_entries_many(dirs) }
            fn fix_app_perms(&self, p: &Path) -> io::Result<Option<String>> { self.fs.fix_app_perms(p) }
            fn game_running(&self) -> io::Result<bool> { self.fs.game_running() }
            fn stop_game(&self) -> io::Result<()> { self.fs.stop_game() }
            fn list_dir(&self, p: &Path) -> io::Result<Vec<String>> { self.fs.list_dir(p) }
            fn list_entries(&self, p: &Path) -> io::Result<Vec<crate::Entry>> {
                if norm(p) == self.dir && !self.failed.swap(true, std::sync::atomic::Ordering::Relaxed) {
                    return Err(io::Error::other("listing failed"));
                }
                self.fs.list_entries(p)
            }
            fn remove_dir_all(&self, p: &Path) -> io::Result<()> { self.fs.remove_dir_all(p) }
            fn remove_file(&self, p: &Path) -> io::Result<()> { self.fs.remove_file(p) }
            fn remove_files(&self, paths: &[PathBuf]) -> Vec<io::Result<()>> { self.fs.remove_files(paths) }
            fn list_entries_deep(&self, dir: &Path) -> io::Result<Vec<(crate::Entry, Vec<crate::Entry>)>> { self.fs.list_entries_deep(dir) }
            fn list_set_tree(&self, dir: &Path, sub: &[&str]) -> io::Result<Vec<(crate::Entry, Vec<crate::Entry>)>> { self.fs.list_set_tree(dir, sub) }
            fn rename_dir(&self, from: &Path, to: &Path, origin: Option<&str>) -> io::Result<()> { self.fs.rename_dir(from, to, origin) }
            fn remove_empty_dirs(&self, paths: &[PathBuf]) -> Vec<io::Result<()>> { self.fs.remove_empty_dirs(paths) }
        }

        /// A [`MemFs`] whose files under `dir` can't be read (`read`, `read_many`), though
        /// every listing of them goes through.
        struct FailReadsUnder {
            fs: MemFs,
            dir: String,
        }

        impl FailReadsUnder {
            fn blocked(&self, p: &Path) -> bool {
                norm(p).starts_with(&format!("{}/", self.dir))
            }
        }

        impl Fs for FailReadsUnder {
            fn read(&self, p: &Path) -> io::Result<Vec<u8>> {
                if self.blocked(p) {
                    return Err(io::Error::other("read failed"));
                }
                self.fs.read(p)
            }
            fn read_many(&self, paths: &[PathBuf]) -> Vec<io::Result<Vec<u8>>> {
                paths.iter().map(|p| self.read(p)).collect()
            }
            fn write(&self, p: &Path, d: &[u8]) -> io::Result<()> { self.fs.write(p, d) }
            fn info(&self, p: &Path) -> io::Result<Option<crate::FileInfo>> { self.fs.info(p) }
            fn stat_many(&self, paths: &[PathBuf]) -> Vec<io::Result<Option<crate::FileInfo>>> { self.fs.stat_many(paths) }
            fn is_dir(&self, p: &Path) -> io::Result<bool> { self.fs.is_dir(p) }
            fn create_dir_all(&self, p: &Path) -> io::Result<()> { self.fs.create_dir_all(p) }
            fn create_dir(&self, p: &Path) -> io::Result<()> { self.fs.create_dir(p) }
            fn create_game_dir(&self, p: &Path) -> io::Result<()> { self.fs.create_game_dir(p) }
            fn remove_game_files(&self, paths: &[PathBuf]) -> Vec<io::Result<()>> { self.fs.remove_game_files(paths) }
            fn list_entries_many(&self, dirs: &[PathBuf]) -> Vec<io::Result<Vec<crate::Entry>>> { self.fs.list_entries_many(dirs) }
            fn fix_app_perms(&self, p: &Path) -> io::Result<Option<String>> { self.fs.fix_app_perms(p) }
            fn game_running(&self) -> io::Result<bool> { self.fs.game_running() }
            fn stop_game(&self) -> io::Result<()> { self.fs.stop_game() }
            fn list_dir(&self, p: &Path) -> io::Result<Vec<String>> { self.fs.list_dir(p) }
            fn list_entries(&self, p: &Path) -> io::Result<Vec<crate::Entry>> { self.fs.list_entries(p) }
            fn remove_dir_all(&self, p: &Path) -> io::Result<()> { self.fs.remove_dir_all(p) }
            fn remove_file(&self, p: &Path) -> io::Result<()> { self.fs.remove_file(p) }
            fn remove_files(&self, paths: &[PathBuf]) -> Vec<io::Result<()>> { self.fs.remove_files(paths) }
            fn list_entries_deep(&self, dir: &Path) -> io::Result<Vec<(crate::Entry, Vec<crate::Entry>)>> { self.fs.list_entries_deep(dir) }
            fn list_set_tree(&self, dir: &Path, sub: &[&str]) -> io::Result<Vec<(crate::Entry, Vec<crate::Entry>)>> { self.fs.list_set_tree(dir, sub) }
            fn rename_dir(&self, from: &Path, to: &Path, origin: Option<&str>) -> io::Result<()> { self.fs.rename_dir(from, to, origin) }
            fn remove_empty_dirs(&self, paths: &[PathBuf]) -> Vec<io::Result<()>> { self.fs.remove_empty_dirs(paths) }
        }

        /// A Highlights folder that lists but whose files can't be read (the game's, the
        /// copy's a push carries, the set's a restore carries) gets a push and a restore
        /// refused for the kind, with nothing removed anywhere and the game's files as
        /// they were.
        #[test]
        fn unreadable_highlights_files_remove_nothing() {
            // The game has GROUPS and THL; the copy and the newest set GROUPS only.
            let setup = || {
                let (fs, l) = seeded();
                fs.put(&game_hl(&l, &a(), GROUPS), X);
                pull_account(&fs, &l, &a(), now()).unwrap();
                back_up_now(&fs, &l, &a(), now()).unwrap();
                fs.put(&game_hl(&l, &a(), THL), Y);
                (fs, l)
            };
            let copy_dir = |l: &Layout| format!("{}/Highlights", norm(&l.current_copies(&a())));
            let set_dir = |fs: &MemFs, l: &Layout| format!("{}/Highlights", norm(&newest_set(fs, l, &a()).dir));
            for (what, dir) in [("push, game", 0), ("push, copy", 1), ("restore, game", 0), ("restore, set", 2)] {
                let (fs, l) = setup();
                let set = newest_set(&fs, &l, &a());
                let dir = match dir {
                    0 => game_dir(&l, &a()),
                    1 => copy_dir(&l),
                    _ => set_dir(&fs, &l),
                };
                let wrapped = FailReadsUnder { fs, dir };
                let rep = if what.starts_with("push") { push_each(&wrapped, &l, &[a()]) } else { restore(&wrapped, &l, &a(), &set) }.unwrap();
                let fs = wrapped.fs;
                assert!(rep.failures > 0, "{what}: {:#?}", texts(&rep));
                assert_eq!(fs.game_removals(), vec![], "{what}: nothing removed: {:#?}", texts(&rep));
                assert_eq!(game_set(&fs, &l, &a()), set_of(&[(GROUPS, X), (THL, Y)]), "{what}");
                assert_eq!(copy_set(&fs, &l, &a()), set_of(&[(GROUPS, X)]), "{what}");
            }
        }

        /// The folder a mirror copies from that can't be listed never reads as empty (which
        /// would remove every file of the folder it mirrors to): a pull whose game folder,
        /// a push whose copy folder, a restore whose set folder can't be listed removes
        /// nothing, and says why. Only that listing fails: the backups before any removal
        /// would go through.
        #[test]
        fn unlistable_game_folder_never_reads_as_empty() {
            let setup = || {
                let (fs, l) = seeded();
                fs.put(&game_hl(&l, &a(), GROUPS), X);
                fs.put(&game_hl(&l, &a(), THL), Y);
                pull_account(&fs, &l, &a(), now()).unwrap();
                back_up_now(&fs, &l, &a(), now()).unwrap();
                (fs, l)
            };
            // A pull: the game's folder.
            let (fs, l) = setup();
            let fs = FailFirstListing::new(fs, game_dir(&l, &a()));
            let rep = pull_account(&fs, &l, &a(), now()).unwrap();
            assert!(fs.failed());
            assert!(texts(&rep).iter().any(|t| t.contains("Highlights/ not copied: could not read") && t.contains("Your copies are kept as they were")), "{:#?}", texts(&rep));
            assert_eq!(copy_set(&fs.fs, &l, &a()), set_of(&[(GROUPS, X), (THL, Y)]), "the copy's kept");
            // A push of the account's own copies: the copy's folder.
            let (fs, l) = setup();
            let fs = FailFirstListing::new(fs, format!("{}/Highlights", norm(&l.current_copies(&a()))));
            let rep = push_each(&fs, &l, &[a()]).unwrap();
            assert!(fs.failed());
            assert!(texts(&rep).iter().any(|t| t.contains("nothing copied: the copy") && t.contains("could not be read")), "{:#?}", texts(&rep));
            assert_eq!(game_set(&fs.fs, &l, &a()), set_of(&[(GROUPS, X), (THL, Y)]), "the game's kept");
            // A restore: the set's folder.
            let (fs, l) = setup();
            let set = newest_set(&fs, &l, &a());
            fs.put(&game_hl(&l, &a(), THL2), Z);
            let fs = FailFirstListing::new(fs, format!("{}/Highlights", norm(&set.dir)));
            let refused = restore(&fs, &l, &a(), &set);
            assert!(fs.failed());
            assert!(matches!(&refused, Err(Refused::CheckFailed(w)) if w.contains("could not be read")), "{refused:?}");
            assert_eq!(game_set(&fs.fs, &l, &a()), set_of(&[(GROUPS, X), (THL, Y), (THL2, Z)]), "the game's kept");
            assert!(fs.fs.game_removals().is_empty());
            // A Copy to another account: the target's own folder, which says what it has
            // (what is created, what goes): that kind left as the target has it, said.
            let (fs, l) = setup();
            fs.put(&game_hl(&l, &b(), GROUPS), Z);
            fs.put(&game_hl(&l, &b(), THL2), Z);
            let before = game_set(&fs, &l, &b());
            let fs = FailFirstListing::new(fs, game_dir(&l, &b()));
            let rep = push(&fs, &l, &PushSource::From(a()), &[b()], Kind::ALL, now(), &crate::Versions::default()).unwrap();
            assert!(fs.failed());
            assert!(texts(&rep).iter().any(|t| t.starts_with(&format!("{}: Highlights/ not copied: could not read", b().key()))), "{:#?}", texts(&rep));
            assert!(!texts(&rep).iter().any(|t| t.contains("Highlights/") && (t.ends_with("(new file)") || t.ends_with("removed"))), "{:#?}", texts(&rep));
            assert_eq!(game_set(&fs.fs, &l, &b()), before, "the target's kept");
            assert!(fs.fs.game_removals().is_empty());
        }

        /// A removal that fails is a failed line, never "already gone": the file stays
        /// and its sync record line too.
        #[test]
        fn a_failed_removal_never_reads_as_gone() {
            let (fs, l) = seeded();
            fs.put(&game_hl(&l, &a(), GROUPS), X);
            fs.put(&game_hl(&l, &a(), THL), Y);
            pull_account(&fs, &l, &a(), now()).unwrap();
            fs.remove(&format!("{}/Highlights/{THL}", norm(&l.current_copies(&a()))));
            fs.fail_writes_under(&game_dir(&l, &a()));
            let rep = push_each(&fs, &l, &[a()]).unwrap();
            fs.clear_failures();
            assert!(rep.failures > 0, "{:#?}", texts(&rep));
            assert!(texts(&rep).iter().any(|t| t.contains("Could not remove") && t.contains(THL)), "{:#?}", texts(&rep));
            assert!(!texts(&rep).iter().any(|t| t.ends_with("removed") || t.contains("already gone")), "{:#?}", texts(&rep));
            assert_eq!(fs.get(&game_hl(&l, &a(), THL)).as_deref(), Some(Y));
            assert!(hl_record_of(&fs, &l, &a()).unwrap().contains(THL), "its record line kept");
        }

        /// While the game runs, push, Copy and restore are refused with nothing written or
        /// removed, Highlights and all.
        #[test]
        fn game_running_refuses_push_and_restore_with_highlights() {
            let (fs, l) = seeded();
            fs.put(&game_hl(&l, &a(), GROUPS), X);
            fs.put(&game_hl(&l, &b(), THL), Y);
            pull_account(&fs, &l, &a(), now()).unwrap();
            pull_account(&fs, &l, &b(), now()).unwrap();
            back_up_now(&fs, &l, &a(), now()).unwrap();
            let set = newest_set(&fs, &l, &a());
            fs.put(&game_hl(&l, &a(), THL2), Z);
            fs.remove(&format!("{}/Highlights/{GROUPS}", norm(&l.current_copies(&a()))));
            fs.set_running(true);
            let before = snapshot(&fs);
            assert!(push_each(&fs, &l, &[a()]).is_err());
            assert!(push(&fs, &l, &PushSource::From(a()), &[b()], Kind::ALL, now(), &crate::Versions::default()).is_err());
            assert!(restore(&fs, &l, &a(), &set).is_err());
            assert_eq!(snapshot(&fs), before);
            assert!(fs.game_removals().is_empty());
        }

        /// A damaged Highlights file makes the pull skip the whole kind: the copy's
        /// Highlights stay as they were, the other files are pulled.
        #[test]
        fn damaged_highlight_skips_whole_kind_on_pull() {
            let (fs, l) = seeded();
            fs.put(&game_hl(&l, &a(), GROUPS), X);
            fs.put(&game_hl(&l, &a(), THL), Y);
            pull_account(&fs, &l, &a(), now()).unwrap();
            fs.put(&game_hl(&l, &a(), GROUPS), Z);
            fs.put(&game_hl(&l, &a(), THL), CUT);
            let swaps = bytes("changed", &a(), FileKind::EntrySwaps);
            fs.put(&game_file(&l, &a(), FileKind::EntrySwaps), &swaps);
            let rep = pull_account(&fs, &l, &a(), now()).unwrap();
            assert_eq!(rep.failures, 1, "{:#?}", texts(&rep));
            assert!(texts(&rep).iter().any(|t| t.contains("Highlights/ not copied") && t.contains("kept as they were")), "{:#?}", texts(&rep));
            assert_eq!(copy_set(&fs, &l, &a()), set_of(&[(GROUPS, X), (THL, Y)]));
            assert_eq!(fs.get(&cur_file(&l, &a(), FileKind::EntrySwaps)), Some(swaps));
        }

        /// Restoring a set puts its Highlights back exactly: changed files back, files it
        /// lacks removed (after a backup set holds them).
        #[test]
        fn restore_puts_highlights_back_exactly() {
            let (fs, l) = seeded();
            fs.put(&game_hl(&l, &a(), GROUPS), X);
            fs.put(&game_hl(&l, &a(), THL), Y);
            back_up_now(&fs, &l, &a(), now()).unwrap();
            let set = newest_set(&fs, &l, &a());
            fs.put(&game_hl(&l, &a(), GROUPS), Z);
            fs.remove(&game_hl(&l, &a(), THL));
            fs.put(&game_hl(&l, &a(), THL2), Z);
            let rep = restore(&fs, &l, &a(), &set).unwrap();
            assert_eq!(rep.failures, 0, "{:#?}", texts(&rep));
            assert_eq!(game_set(&fs, &l, &a()), set_of(&[(GROUPS, X), (THL, Y)]));
            assert_eq!(every_removal_backed_up(&fs, &l, &[a()]), 1);
        }

        /// A set that recorded no Highlights (an empty folder) restores as none: every game
        /// Highlights file goes, each backed up first.
        #[test]
        fn restore_of_empty_record_removes_all() {
            let (fs, l) = seeded();
            back_up_now(&fs, &l, &a(), now()).unwrap();
            let set = newest_set(&fs, &l, &a());
            assert!(set.recorded.contains(&Kind::Highlights), "{set:?}");
            fs.put(&game_hl(&l, &a(), GROUPS), X);
            fs.put(&game_hl(&l, &a(), THL), Y);
            let rep = restore(&fs, &l, &a(), &set).unwrap();
            assert_eq!(rep.failures, 0, "{:#?}", texts(&rep));
            assert_eq!(game_set(&fs, &l, &a()), vec![]);
            assert_eq!(every_removal_backed_up(&fs, &l, &[a()]), 2);
        }

        /// A set made before Highlights were carried (no Highlights folder) leaves the
        /// game's Highlights alone when restored.
        #[test]
        fn pre_change_set_leaves_highlights_alone() {
            let (fs, l) = seeded();
            let dir = norm(&l.backup_dir_for(&a()));
            fs.put(&format!("{dir}/2026-11-01_10-00-00Z/entryswaps.dat"), &bytes("old", &a(), FileKind::EntrySwaps));
            let set = newest_set(&fs, &l, &a());
            assert!(!set.recorded.contains(&Kind::Highlights), "{set:?}");
            fs.put(&game_hl(&l, &a(), GROUPS), X);
            let rep = restore(&fs, &l, &a(), &set).unwrap();
            assert_eq!(rep.failures, 0, "{:#?}", texts(&rep));
            assert_eq!(game_set(&fs, &l, &a()), set_of(&[(GROUPS, X)]));
            assert!(fs.game_removals().iter().all(|(p, _)| p.is_empty()));
        }

        /// The set's Highlights folder is checked as listed before anything is restored:
        /// one that can't be read, or changed since, refuses the restore, nothing written.
        #[test]
        fn unlistable_set_folder_refuses_restore() {
            let (fs, l) = seeded();
            fs.put(&game_hl(&l, &a(), GROUPS), X);
            back_up_now(&fs, &l, &a(), now()).unwrap();
            let set = newest_set(&fs, &l, &a());
            fs.put(&game_hl(&l, &a(), THL), Y);
            fs.put(&game_file(&l, &a(), FileKind::EntrySwaps), b"swaps changed");
            let before = snapshot(&fs);
            let folder = format!("{}/Highlights", norm(&set.dir));
            fs.fail_reads_under(&folder);
            let refused = restore(&fs, &l, &a(), &set);
            fs.clear_failures();
            assert!(matches!(&refused, Err(Refused::CheckFailed(w)) if w.contains("could not be read")), "{refused:?}");
            assert_eq!(snapshot(&fs), before);
            fs.put(&format!("{folder}/{THL2}"), Z);
            let before = snapshot(&fs);
            let refused = restore(&fs, &l, &a(), &set);
            assert!(matches!(&refused, Err(Refused::CheckFailed(w)) if w.contains("changed since it was listed")), "{refused:?}");
            assert_eq!(snapshot(&fs), before);
        }

        /// A source with no Highlights files, or no folder, skips the kind: the target's
        /// own are kept.
        #[test]
        fn copy_from_source_without_highlights_skips() {
            for empty_folder in [false, true] {
                let (fs, l) = seeded();
                if empty_folder {
                    fs.mkdir(&game_dir(&l, &a()));
                }
                fs.put(&game_hl(&l, &b(), THL), Y);
                let rep = copy(&fs, &l, &a(), &[b()]).unwrap();
                assert_eq!(rep.failures, 0, "{:#?}", texts(&rep));
                assert_eq!(game_set(&fs, &l, &b()), set_of(&[(THL, Y)]), "empty folder: {empty_folder}");
                assert!(fs.game_removals().iter().all(|(p, _)| p.is_empty()));
            }
        }

        /// Copied from a copy with no Highlights folder (an older version's): the target's
        /// own are kept, and a line says why.
        #[test]
        fn copy_from_copy_without_folder_skips_with_line() {
            let (fs, l) = seeded();
            seed_current(&fs, &l, "copy");
            fs.put(&game_hl(&l, &b(), THL), Y);
            let rep = push(&fs, &l, &PushSource::From(a()), &[b()], Kind::ALL, now(), &crate::Versions::default()).unwrap();
            assert_eq!(rep.failures, 0, "{:#?}", texts(&rep));
            assert_eq!(game_set(&fs, &l, &b()), set_of(&[(THL, Y)]));
            assert!(texts(&rep).iter().any(|t| t.contains("Highlights/ not copied") && t.contains("has no such folder")), "{:#?}", texts(&rep));
        }

        /// A target with no Highlights folder gets one, made by the game's user: so does
        /// a copy without one.
        #[test]
        fn missing_highlights_folder_is_created() {
            let (fs, l) = seeded();
            fs.put(&game_hl(&l, &a(), GROUPS), X);
            let rep = copy(&fs, &l, &a(), &[b()]).unwrap();
            assert_eq!(rep.failures, 0, "{:#?}", texts(&rep));
            assert_eq!(copy_set(&fs, &l, &a()), set_of(&[(GROUPS, X)]));
            assert_eq!(game_set(&fs, &l, &b()), set_of(&[(GROUPS, X)]));
        }

        /// A game file holding the copy's highlights in another order is the same: left as
        /// it is, not backed up nor written.
        #[test]
        fn reordered_game_file_is_unchanged() {
            let (fs, l) = seeded();
            let game: &[u8] = br#"{"6":["2|Man|Talk"],"7":["1|Goblin|Attack"]}"#;
            let copy: &[u8] = br#"{"7":["1|Goblin|Attack"],"6":["2|Man|Talk"]}"#;
            fs.put(&game_hl(&l, &a(), GROUPS), game);
            pull_account(&fs, &l, &a(), now()).unwrap();
            fs.put(&format!("{}/Highlights/{GROUPS}", norm(&l.current_copies(&a()))), copy);
            let sets = crate::backup::list_backups(&fs, &l, &a()).len();
            let rep = push_each(&fs, &l, &[a()]).unwrap();
            assert_eq!(rep.failures, 0, "{:#?}", texts(&rep));
            assert_eq!(fs.get(&game_hl(&l, &a(), GROUPS)).as_deref(), Some(game));
            assert_eq!(crate::backup::list_backups(&fs, &l, &a()).len(), sets, "no set made: {:#?}", texts(&rep));
        }

        /// A pull removes the copy of a file the game no longer has, and its record line.
        #[test]
        fn a_pull_drops_the_record_line_of_a_removed_copy() {
            let (fs, l) = seeded();
            fs.put(&game_hl(&l, &a(), GROUPS), X);
            fs.put(&game_hl(&l, &a(), THL), Y);
            pull_account(&fs, &l, &a(), now()).unwrap();
            assert!(hl_record_of(&fs, &l, &a()).unwrap().contains(THL));
            fs.remove(&game_hl(&l, &a(), THL));
            let rep = pull_account(&fs, &l, &a(), now()).unwrap();
            assert_eq!(rep.failures, 0, "{:#?}", texts(&rep));
            assert_eq!(copy_set(&fs, &l, &a()), set_of(&[(GROUPS, X)]));
            let record = hl_record_of(&fs, &l, &a()).unwrap();
            assert!(record.contains(GROUPS) && !record.contains(THL), "{record}");
            assert!(texts(&rep).iter().any(|t| t.ends_with(&format!("Highlights/{THL} removed"))), "{:#?}", texts(&rep));
        }

        /// A Copy from B to itself (pushed back) that removes a game file drops its record
        /// line; one to another account keeps that account's record as it was.
        #[test]
        fn a_copy_drops_the_record_lines_of_files_it_removed() {
            let (fs, l) = seeded();
            fs.put(&game_hl(&l, &b(), GROUPS), X);
            fs.put(&game_hl(&l, &b(), THL), Y);
            pull_account(&fs, &l, &b(), now()).unwrap();
            fs.remove(&format!("{}/Highlights/{THL}", norm(&l.current_copies(&b()))));
            let rep = push_each(&fs, &l, &[b()]).unwrap();
            assert_eq!(rep.failures, 0, "{:#?}", texts(&rep));
            assert_eq!(game_set(&fs, &l, &b()), set_of(&[(GROUPS, X)]));
            let record = hl_record_of(&fs, &l, &b()).unwrap();
            assert!(record.contains(GROUPS) && !record.contains(THL), "{record}");
        }

        /// A Copy A -> B that removes a game file of B's leaves B's record saying that file
        /// is gone from the game (its copy hash kept): a later change in A's Highlights is
        /// no "changed in the game since the last copy" on the next Copy into B.
        #[test]
        fn a_copy_that_removed_a_file_warns_of_nothing_after() {
            let (fs, l) = seeded();
            fs.put(&game_hl(&l, &a(), GROUPS), X);
            fs.put(&game_hl(&l, &b(), GROUPS), Z);
            fs.put(&game_hl(&l, &b(), THL), Y);
            pull_account(&fs, &l, &b(), now()).unwrap();
            let rep = copy(&fs, &l, &a(), &[b()]).unwrap();
            assert_eq!(rep.failures, 0, "{:#?}", texts(&rep));
            assert_eq!(game_set(&fs, &l, &b()), set_of(&[(GROUPS, X)]));
            let record = hl_record_of(&fs, &l, &b()).unwrap();
            assert!(record.contains(&format!("Highlights/{THL} - ")), "gone from the game, its copy hash kept: {record}");
            // A plays and changes its highlights; the next Copy into B.
            fs.put(&game_hl(&l, &a(), GROUPS), Y);
            let found = copy_conflicts(&fs, &l, &a(), &[b()], Kind::ALL, &crate::Versions::default(), false).unwrap();
            assert!(found.conflicts.is_empty(), "{found:?}");
            // B's game gets the removed file back (played since): that is a change.
            fs.put(&game_hl(&l, &b(), THL), Z);
            let found = copy_conflicts(&fs, &l, &a(), &[b()], Kind::ALL, &crate::Versions::default(), false).unwrap();
            assert_eq!(found.conflicts.len(), 1, "{found:?}");
        }

        /// A restore whose copy removal fails after the game file went: the record says
        /// the game file is gone (the copy's hash kept), never what it was.
        #[test]
        fn a_restore_whose_copy_removal_failed_records_the_game_file_gone() {
            let (fs, l) = seeded();
            fs.put(&game_hl(&l, &a(), GROUPS), X);
            pull_account(&fs, &l, &a(), now()).unwrap();
            back_up_now(&fs, &l, &a(), now()).unwrap();
            let set = newest_set(&fs, &l, &a());
            fs.put(&game_hl(&l, &a(), THL), Y);
            pull_account(&fs, &l, &a(), now()).unwrap();
            fs.fail_writes_under(&format!("{}/Highlights/{THL}", norm(&l.current_copies(&a()))));
            let rep = restore(&fs, &l, &a(), &set).unwrap();
            fs.clear_failures();
            assert!(rep.failures > 0, "{:#?}", texts(&rep));
            assert_eq!(game_set(&fs, &l, &a()), set_of(&[(GROUPS, X)]));
            assert_eq!(copy_set(&fs, &l, &a()), set_of(&[(GROUPS, X), (THL, Y)]), "the copy's removal failed");
            let record = hl_record_of(&fs, &l, &a()).unwrap();
            assert!(record.contains(&format!("Highlights/{THL} - {:016x}", crate::synced::sync_hash(&hl(THL), Y))), "{record}");
        }

        /// A pull from a game with no Highlights left, of an account whose copy of a game
        /// file was edited: the one set of edited copies, taken before that file is
        /// overwritten, holds the edited file and every Highlights copy file, before any
        /// of them is removed.
        #[test]
        fn a_pull_emptying_highlights_after_an_edited_file_backs_up_both_in_one_set() {
            let (fs, l) = seeded();
            fs.put(&game_hl(&l, &a(), GROUPS), X);
            fs.put(&game_hl(&l, &a(), THL), Y);
            pull_account(&fs, &l, &a(), now()).unwrap();
            let sets = crate::backup::list_backups(&fs, &l, &a()).len();
            fs.remove(&game_hl(&l, &a(), GROUPS));
            fs.remove(&game_hl(&l, &a(), THL));
            let es = format!("{}/{}", norm(&l.current_copies(&a())), FileKind::EntrySwaps.file_name());
            fs.put(&es, b"edited by hand");
            let rep = pull_account(&fs, &l, &a(), now()).unwrap();
            assert_eq!(rep.failures, 0, "{:#?}", texts(&rep));
            assert_eq!(copy_set(&fs, &l, &a()), vec![], "emptied");
            let all = crate::backup::list_backups(&fs, &l, &a());
            assert_eq!(all.len(), sets + 1, "one set: {:#?}", texts(&rep));
            let mut held: Vec<String> = all[0].files.iter().map(|f| f.name.to_string()).collect();
            held.sort();
            assert_eq!(held, ["Highlights/50_50_thl.json", "Highlights/groups_hl.json", "entryswaps.dat"]);
            assert_eq!(every_removal_backed_up_copy(&fs, &l), 2);
        }

        /// Every copy Highlights file removed so far was, as it went, in a complete backup
        /// set of `a` with equal bytes; how many were checked.
        fn every_removal_backed_up_copy(fs: &MemFs, l: &Layout) -> usize {
            let (cur, backups) = (format!("{}/Highlights/", norm(&l.current_copies(&a()))), norm(&l.backup_dir_for(&a())));
            let mut checked = 0;
            for (paths, then) in fs.game_removals() {
                for p in paths.iter().filter(|p| p.starts_with(&cur)) {
                    let name = &p[cur.len()..];
                    let data = &then[p];
                    let held = then.iter().any(|(k, d)| {
                        let Some(set) = k.strip_prefix(&format!("{backups}/")).and_then(|r| r.strip_suffix(&format!("/Highlights/{name}"))) else { return false };
                        d == data && !set.contains('/') && then.contains_key(&format!("{backups}/{set}/{}", crate::fs::SET_COMPLETE))
                    });
                    assert!(held, "{p} removed without a backup holding it");
                    checked += 1;
                }
            }
            checked
        }

        /// A pull from a game with no Highlights left empties the copy's: its files,
        /// unedited, are backed up whole first (and only then); a pull that removes some of
        /// them, not all, backs up nothing unedited.
        #[test]
        fn a_pull_emptying_the_copys_highlights_backs_them_up_first() {
            let (fs, l) = seeded();
            fs.put(&game_hl(&l, &a(), GROUPS), X);
            fs.put(&game_hl(&l, &a(), THL), Y);
            pull_account(&fs, &l, &a(), now()).unwrap();
            fs.remove(&game_hl(&l, &a(), THL));
            pull_account(&fs, &l, &a(), now()).unwrap();
            let backed = |d: &[u8]| fs.paths().into_iter().any(|p| !p.contains("/current/") && !p.contains("/users/") && p.ends_with(".json") && fs.get(&p).as_deref() == Some(d));
            assert!(!backed(Y), "one of two removed: nothing unedited backed up");
            fs.remove(&game_hl(&l, &a(), GROUPS));
            let rep = pull_account(&fs, &l, &a(), now()).unwrap();
            assert_eq!(rep.failures, 0, "{:#?}", texts(&rep));
            assert_eq!(copy_set(&fs, &l, &a()), vec![], "emptied");
            assert!(backed(X), "backed up first: {:#?}", fs.paths());
            let removed = fs.game_removals().into_iter().last().unwrap();
            assert!(removed.0.iter().any(|p| p.contains("/current/")), "the copy's removal: {:?}", removed.0);
            let held = removed.1.iter().any(|(p, d)| d == X && !p.contains("/current/") && !p.contains("/users/"));
            assert!(held, "the backup was there before the removal");
        }

        /// An edited Highlights copy is backed up, the kind whole, before a pull replaces it.
        #[test]
        fn an_edited_copy_is_backed_up_whole_before_a_pull() {
            let (fs, l) = seeded();
            fs.put(&game_hl(&l, &a(), GROUPS), X);
            fs.put(&game_hl(&l, &a(), THL), Y);
            pull_account(&fs, &l, &a(), now()).unwrap();
            let edited: &[u8] = br#"{"9":["edited"]}"#;
            fs.put(&format!("{}/Highlights/{GROUPS}", norm(&l.current_copies(&a()))), edited);
            fs.put(&game_hl(&l, &a(), GROUPS), Z);
            let rep = pull_account(&fs, &l, &a(), now()).unwrap();
            assert_eq!(rep.failures, 0, "{:#?}", texts(&rep));
            assert_eq!(copy_set(&fs, &l, &a()), set_of(&[(GROUPS, Z), (THL, Y)]));
            let held: Vec<String> = fs.paths().into_iter().filter(|p| fs.get(p).as_deref() == Some(edited)).collect();
            assert_eq!(held.len(), 1, "{held:?}");
            let folder = held[0].strip_suffix(&format!("/{GROUPS}")).unwrap();
            assert!(!folder.starts_with(&norm(&l.current_copies(&a()))), "{folder}");
            assert_eq!(fs.get(&format!("{folder}/{THL}")).as_deref(), Some(Y), "the kind whole, in the same set");
        }
    }

    /// What the operations cost in root commands with Highlights files: every `Fs` call
    /// below a job's `CachedFs` is one root command on the phone. Highlights add at most
    /// one command per batch, never one per account or per highlights file (but the writes
    /// of the files themselves, one each, as every file's).
    mod cost {
        use super::*;
        use crate::fs::counting::Counting;
        use crate::CachedFs;
        use std::collections::BTreeMap;
        use std::sync::Arc;

        /// `seeded`, every phone account's copies made (as a pull leaves them), and `m`
        /// highlights files in each phone account's game folder and copy.
        fn with_highlights(m: usize) -> (Arc<Counting<MemFs>>, Layout) {
            let (fs, l) = seeded();
            for a in [a(), b(), c()] {
                for i in 0..m {
                    let name = if i == 0 { "groups_hl.json".to_string() } else { format!("{i}_{i}_thl.json") };
                    fs.put(&format!("{}/Highlights/{name}", norm(&a.base(&l).unwrap())), format!("{{\"{i}\":[\"{}\"]}}", a.key()).as_bytes());
                }
            }
            pull_all(&fs, &l, now()).unwrap();
            (Arc::new(Counting::new(fs)), l)
        }

        /// The root commands of `f`, run as one job (its own `CachedFs`), and their log.
        fn job(c: &Arc<Counting<MemFs>>, f: impl FnOnce(&dyn Fs)) -> (usize, BTreeMap<&'static str, usize>, Vec<String>) {
            c.reset();
            f(&CachedFs::new(c.clone()));
            (c.total(), c.calls(), c.log())
        }

        /// Every game file of `a` changed, its highlights too: what a pull, push or
        /// restore has to carry.
        fn played(c: &Counting<MemFs>, l: &Layout, a: &AccountId, tag: &str) {
            let fs = &c.inner;
            fs.put(&game_file(l, a, FileKind::EntrySwaps), &bytes(tag, a, FileKind::EntrySwaps));
            for p in fs.paths().into_iter().filter(|p| p.starts_with(&format!("{}/Highlights/", norm(&a.base(l).unwrap())))) {
                fs.put(&p, format!("{{\"{tag}\":[\"x\"]}}").as_bytes());
            }
        }

        /// Each operation's root commands with `m` highlights files per account: its name,
        /// every command, and those that are writes.
        fn costs(m: usize, show: bool) -> Vec<(&'static str, usize, usize)> {
            let mut out = Vec::new();
            let mut say = |what: &'static str, (n, by, log): &(usize, BTreeMap<&'static str, usize>, Vec<String>)| {
                if show {
                    eprintln!("COST m={m} {what}: {n} {by:?}");
                    for line in log {
                        eprintln!("    {line}");
                    }
                }
                out.push((what, *n, by.get("write").copied().unwrap_or(0)));
            };
            let copy = |targets: &[AccountId]| {
                let (k, l) = with_highlights(m);
                played(&k, &l, &a(), "copied");
                job(&k, |fs| {
                    let mut rep = pull_account(fs, &l, &a(), now()).unwrap();
                    rep.append(push(fs, &l, &PushSource::From(a()), targets, Kind::ALL, now(), &crate::Versions::default()).unwrap());
                    assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
                })
            };
            say("copy a to b", &copy(&[b()]));
            say("copy a to b and c", &copy(&[b(), c()]));
            let (cp, l) = with_highlights(m);
            for p in cp.inner.paths().into_iter().filter(|p| p.starts_with(&format!("{}/", norm(&l.current_copies(&a()))))) {
                if p.ends_with(".json") || p.ends_with("entryswaps.dat") {
                    cp.inner.put(&p, if p.ends_with(".json") { b"{\"pushed\":[\"x\"]}".to_vec() } else { bytes("pushed", &a(), FileKind::EntrySwaps) }.as_slice());
                }
            }
            say("push a to itself", &job(&cp, |fs| {
                let rep = push(fs, &l, &PushSource::Each, &[a()], Kind::ALL, now(), &crate::Versions::default()).unwrap();
                assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
            }));
            let (k, l) = with_highlights(m);
            played(&k, &l, &a(), "pulled");
            say("pull a", &job(&k, |fs| {
                let rep = pull_account(fs, &l, &a(), now()).unwrap();
                assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
            }));
            let (k, l) = with_highlights(m);
            back_up_now(&k.inner, &l, &a(), now()).unwrap();
            let set = crate::backup::list_backups(&k.inner, &l, &a()).into_iter().next().unwrap();
            played(&k, &l, &a(), "restored");
            say("restore a", &job(&k, |fs| {
                let rep = crate::restore::restore_to_game(fs, &l, &a(), &set, now() + chrono::Duration::seconds(1), &crate::Versions::default()).unwrap();
                assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
            }));
            say("status of a, b, c", &job(&k, |fs| {
                assert_eq!(status_for(fs, &l, &[a(), b(), c()]).len(), 3 * Kind::ALL.len());
            }));
            out
        }

        /// Highlights files cost no command each but their writes (one, five: the same
        /// other commands), and an account with Highlights no command per extra target but
        /// those writes. `COST_LOG=1` prints every command.
        #[test]
        fn highlights_cost_no_command_per_file_or_target() {
            let show = std::env::var("COST_LOG").is_ok();
            let (none, one, five) = (costs(0, show), costs(1, show), costs(5, show));
            let others = |c: &[(&str, usize, usize)]| c.iter().map(|(w, n, writes)| (w.to_string(), n - writes)).collect::<Vec<_>>();
            assert_eq!(others(&five), others(&one), "a command per highlights file");
            // Each target's own Highlights files are read in one batch (what its backup holds).
            let extra = |c: &[(&str, usize, usize)]| c[1].1 - c[1].2 - (c[0].1 - c[0].2);
            assert_eq!(extra(&five), extra(&none) + 1, "a command per target for Highlights");
            // Pinned (before the review fixes, five files: 93, 138, 64, 28, 63, 2; none: 53,
            // 76, 32, 20, 39, 2; before a restore read its game files in one batch, 55 and
            // 36; before a backup set's files were written in one batch, five: 70, 104,
            // 43, 26, 52, 2; none: 49, 71, 30, 18, 34, 2). Of those with five files, writes
            // (not a set's): 17, 26, 8, 8, 14, 0.
            let totals = |c: &[(&str, usize, usize)]| c.iter().map(|(_, n, _)| *n).collect::<Vec<_>>();
            assert_eq!(totals(&five), [63, 90, 36, 26, 45, 2], "{five:?}");
            assert_eq!(totals(&none), [47, 67, 28, 18, 32, 2], "{none:?}");
        }
    }
}
