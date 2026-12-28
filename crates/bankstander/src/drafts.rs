//! Drafts of unsaved edits (accounts spec, addendum 2026-12-09, "Drafts of unsaved
//! edits"): when the app may lose its process with unsaved edits, they are written to
//! the app's private storage, and the next start offers them back.
//!
//! - **When:** on Android when the activity pauses or stops, on the desktop when the
//!   window closes, and at most every [`INTERVAL`] seconds while edits are unsaved (only
//!   when they changed since the last draft), so a kill is covered too.
//! - **What:** the source and its layout, how it is shown, the time, and for each changed
//!   file its edited bytes, the bytes the session was opened from and their hash. A
//!   restore over a file the game changed since merges the edits with it, as Keep my
//!   edits does ([`restore`]). The Highlights edits go in as the lines added and removed
//!   ([`HlOp`]), put back over the folder as read then ([`Session::apply_highlight_ops`]).
//! - **One per source:** each source's draft is its own file, named by a hash of the
//!   source; a new draft replaces only its own source's.
//! - **Removed** after a Save or a Discard of the edits it holds (only that source's).
//! - **Moved aside** when it doesn't read (damaged, or an earlier format): once, as
//!   `<name>.damaged` beside it, never deleted ([`Keeper::load`]).
//!
//! [`Keeper`] holds the latest unsaved session (offered by the UI thread every frame) and
//! writes it; the Android lifecycle hook and the restart path reach it through
//! [`install`].

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use chrono::NaiveDateTime;
use osrs_formats::LineEdit;
use osrs_sync::{write_atomic, AccountId, FileKind, Layout, SaveTarget};

use crate::session::{Area, Session, Workspace};

/// The shortest time between two periodic drafts, in seconds.
pub(crate) const INTERVAL: f64 = 30.0;
/// The first line of a draft file: what it is, and the format's version. Format 2 adds
/// each file's opened-from bytes (an `opened` line after its bytes).
///
/// Extending the format: a reader skips a `key value` line whose key it doesn't know, and
/// when that value is `bytes <n>`, the `n` bytes and the line break after it too. So a
/// new line a reader may ignore keeps this version: a key of its own, and any bytes it
/// carries announced as `bytes <n>`. Raise the version only for a change older readers
/// must not read past (a known line's meaning changes, say).
const MAGIC: &str = "bankstander draft 2";
/// The first line of a draft holding Highlights edits (`hl-add` and `hl-remove` lines,
/// see [`HlOp`]); one without them is still written as format 2, byte for byte. A format
/// 2 reader would skip those lines as unknown and restore the rest, losing them without a
/// word (or refuse a draft of them alone as holding no files): the version tells it
/// instead that this draft isn't one it reads, so it moves it aside whole, once.
const MAGIC_HL: &str = "bankstander draft 3";
const TIME: &str = "%Y-%m-%dT%H:%M:%S";

/// Where drafts are kept, in the app's private storage, never in the sync folder: beside
/// the app's own `…/cache` folder (desktop: `%LOCALAPPDATA%\bankstander\drafts`), or
/// inside any other cache folder (the desktop's fallback in the temp folder), so never
/// loose in a shared folder. On Android it is `<app data>/no_backup/drafts`: never
/// cleared like the cache, and left out of Auto Backup and device transfer.
pub(crate) fn dir_for(cache_dir: &Path) -> PathBuf {
    dir_on(cache_dir, cfg!(target_os = "android"))
}

/// [`dir_for`] for `android` or not.
pub(crate) fn dir_on(cache_dir: &Path, android: bool) -> PathBuf {
    match (cache_dir.file_name().is_some_and(|n| n == "cache"), android) {
        (true, true) => cache_dir.with_file_name("no_backup").join("drafts"),
        (true, false) => cache_dir.with_file_name("drafts"),
        (false, _) => cache_dir.join("drafts"),
    }
}

/// The name of a source's draft file: 16 hex digits of a hash of the source.
pub(crate) fn file_name_of(source: &SaveTarget) -> String {
    let id = match source {
        SaveTarget::Game(a) => format!("game {}", a.key()),
        SaveTarget::Folder { dir, backup_dir } => format!("dir {}\nbackup {}", dir.to_string_lossy(), backup_dir.to_string_lossy()),
    };
    format!("{:016x}.bin", hash(id.as_bytes()))
}

/// A stable hash of a file's bytes (64-bit FNV-1a), to tell whether a source still holds
/// the bytes a draft was made from.
pub(crate) fn hash(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3))
}

/// One changed file of a draft.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct DraftFile {
    pub kind: FileKind,
    /// The edited bytes.
    pub bytes: Vec<u8>,
    /// The hash of the bytes the session was opened from (`None`: there was no file).
    pub base: Option<u64>,
    /// Those bytes themselves, which a restore over a newer file merges against (`None`:
    /// there was no file).
    pub opened: Option<Vec<u8>>,
}

/// One Highlights edit of a draft: a line added to or removed from a file of the folder
/// (by its own name), as the session's edits hold it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HlOp {
    Add(LineEdit),
    Remove(LineEdit),
}

impl HlOp {
    /// The line it adds or removes.
    pub(crate) fn edit(&self) -> &LineEdit {
        match self {
            HlOp::Add(e) | HlOp::Remove(e) => e,
        }
    }

    /// The area of the Highlights its file holds: tile markers in a region file, else the
    /// NPC highlights.
    pub(crate) fn area(&self) -> Area {
        match osrs_formats::region_of(&self.edit().file) {
            Some(_) => Area::TileMarkers,
            None => Area::NpcHighlights,
        }
    }

    /// Its draft line's key and value: `hl-add ["<file>","<line>"]`. The value is a JSON
    /// array, so any character of the file's name or the line (a line break, a quote)
    /// goes in escaped, and comes back as it was.
    fn to_line(&self) -> (&'static str, String) {
        let key = match self {
            HlOp::Add(_) => "hl-add",
            HlOp::Remove(_) => "hl-remove",
        };
        let e = self.edit();
        (key, serde_json::to_string(&[&e.file, &e.line]).expect("two strings"))
    }

    /// The op of a draft line (`key` and `value`, see [`Self::to_line`]).
    fn of_line(key: &str, value: &str) -> Result<HlOp, String> {
        let [file, line]: [String; 2] = serde_json::from_str(value).map_err(|_| "a Highlights line is unreadable")?;
        // Only a file the folder may hold (never a path out of it).
        if file != "groups_hl.json" && osrs_formats::region_of(&file).is_none() {
            return Err("a Highlights line names an unknown file".into());
        }
        let e = LineEdit { file, line };
        Ok(if key == "hl-add" { HlOp::Add(e) } else { HlOp::Remove(e) })
    }
}

/// The line of the start-up question, and the toast after a restore, saying that `n` of a
/// draft's Highlights edits, in `files` files, are not restored (those files can't be
/// edited now), in the style of [`Skip::line`].
pub(crate) fn hl_skip_line(n: usize, files: usize) -> String {
    let (count, verb) = if n == 1 { ("1 Highlights change".to_string(), "is") } else { (format!("{n} Highlights changes"), "are") };
    let what = match (n, files) {
        (1, _) => "the file it changes",
        (_, 1) => "the file they change",
        _ => "the files they change",
    };
    format!("{count} {verb} not restored: {what} can't be edited now.")
}

/// The line of the start-up question for `n` Highlights edits that can't be restored now:
/// the folder can't be read (`why`). With `restored` (the rest of the draft is), they stay
/// in the draft for later; else "Keep for later" keeps them.
pub(crate) fn hl_later_line(n: usize, why: &str, restored: bool) -> String {
    let (count, them) = if n == 1 { ("1 Highlights change".to_string(), "it") } else { (format!("{n} Highlights changes"), "them") };
    let kept = if restored { format!("{} in the draft for later", if n == 1 { "it stays" } else { "they stay" }) } else { format!("Keep for later keeps {them} in the draft") };
    format!("{count} can't be restored now ({why}); {kept}.")
}

/// The toast when held Highlights edits went in once the folder could be read.
pub(crate) fn hl_put_back_line(n: usize) -> String {
    match n {
        1 => "1 Highlights change kept from a draft is put back (unsaved).".into(),
        n => format!("{n} Highlights changes kept from a draft are put back (unsaved)."),
    }
}

/// What a draft's Highlights edits would do restored into a session (see [`hl_check`]).
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct HlCheck {
    /// The edits that would go in (the folder doesn't hold them already).
    pub restore: usize,
    /// Those left out (their file can't be edited now), and from how many files.
    pub skipped: usize,
    pub skipped_files: usize,
    /// The folder can't be read now (why): none go in, and all are kept for later
    /// ([`Keeper::hold`]).
    pub later: Option<String>,
}

/// What `draft`'s Highlights edits would do restored into `now`.
pub(crate) fn hl_check(draft: &Draft, now: &Session) -> HlCheck {
    if draft.highlights.is_empty() {
        return HlCheck::default();
    }
    if let crate::session::HighlightsRead::Unreadable(why) = &*now.highlights() {
        return HlCheck { later: Some(why.clone()), ..HlCheck::default() };
    }
    let r = now.clone().apply_highlight_ops(&draft.highlights);
    HlCheck { restore: r.applied, skipped: r.skipped, skipped_files: r.skipped_files, later: None }
}

/// A draft read from disk.
pub(crate) struct Stored {
    pub draft: Draft,
}

/// A draft of unsaved edits.
#[derive(Debug, Clone)]
pub(crate) struct Draft {
    /// The source as it was named when the draft was written: its account ("Test Main ·
    /// Personal"), or a folder's path. The start-up question names an account afresh (see
    /// `Controller::draft_name`).
    pub shown: String,
    /// When it was written (local time).
    pub at: NaiveDateTime,
    pub source: SaveTarget,
    /// The layout the session was saved with.
    pub layout: Layout,
    pub files: Vec<DraftFile>,
    /// The Highlights edits (format 3; none in a format 2 draft).
    pub highlights: Vec<HlOp>,
}

/// Appends the line `key value`; a value can't hold a line break.
fn put(out: &mut Vec<u8>, key: &str, value: &str) -> Result<(), String> {
    if value.contains('\n') {
        return Err(format!("its {key} holds a line break"));
    }
    out.extend_from_slice(format!("{key} {value}\n").as_bytes());
    Ok(())
}

fn put_path(out: &mut Vec<u8>, key: &str, p: &Path) -> Result<(), String> {
    put(out, key, p.to_str().ok_or_else(|| format!("its {key} folder's path isn't Unicode"))?)
}

/// The file kind called `name` ("entryswaps.dat").
fn kind_named(name: &str) -> Option<FileKind> {
    FileKind::ALL.into_iter().find(|k| k.file_name() == name)
}

/// Reads a draft file front to back.
struct Reader<'a> {
    rest: &'a [u8],
}

impl Reader<'_> {
    fn line(&mut self) -> Result<&str, String> {
        let end = self.rest.iter().position(|c| *c == b'\n').ok_or("it is cut short")?;
        let (text, rest) = (&self.rest[..end], &self.rest[end + 1..]);
        self.rest = rest;
        std::str::from_utf8(text).map_err(|_| "a line isn't UTF-8".to_string())
    }

    /// `len` bytes and the line break after them.
    fn bytes(&mut self, len: usize) -> Result<Vec<u8>, String> {
        if self.rest.len() <= len || self.rest[len] != b'\n' {
            return Err("it is cut short".into());
        }
        let b = self.rest[..len].to_vec();
        self.rest = &self.rest[len + 1..];
        Ok(b)
    }
}

/// A `file` line's value: "<name> <hash or -> <length>".
fn file_line(value: &str) -> Result<(FileKind, Option<u64>, usize), String> {
    let parts: Vec<&str> = value.split(' ').collect();
    let [name, base, len] = parts[..] else { return Err("a file line is unreadable".into()) };
    let kind = kind_named(name).ok_or("a file's name is unknown")?;
    let base = match base {
        "-" => None,
        h => Some(u64::from_str_radix(h, 16).map_err(|_| "a file's hash is unreadable")?),
    };
    Ok((kind, base, len.parse().map_err(|_| "a file's length is unreadable")?))
}

impl Draft {
    /// The account whose old copy in `current/` this draft holds edits of, if it does.
    pub(crate) fn old_copy_of(&self) -> Option<AccountId> {
        let SaveTarget::Folder { dir, .. } = &self.source else { return None };
        let a = AccountId::from_key(&dir.file_name()?.to_string_lossy())?;
        self.source.is_current_of(&self.layout, &a).then_some(a)
    }

    /// The account this draft's source belongs to: its game files, or its old copy.
    pub(crate) fn account(&self) -> Option<AccountId> {
        match &self.source {
            SaveTarget::Game(a) => Some(a.clone()),
            SaveTarget::Folder { .. } => self.old_copy_of(),
        }
    }

    /// Where a restore puts the edits: the source, except for an old copy, whose edits
    /// go into its account's game.
    pub(crate) fn restore_target(&self) -> SaveTarget {
        match self.old_copy_of() {
            Some(a) => SaveTarget::Game(a),
            None => self.source.clone(),
        }
    }

    /// The draft's file contents: text lines, each file's bytes after its line.
    pub(crate) fn to_bytes(&self) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        let magic = if self.highlights.is_empty() { MAGIC } else { MAGIC_HL };
        out.extend_from_slice(format!("{magic}\n").as_bytes());
        put(&mut out, "time", &self.at.format(TIME).to_string())?;
        put(&mut out, "shown", &self.shown)?;
        match &self.source {
            SaveTarget::Game(a) => put(&mut out, "game", &a.key())?,
            SaveTarget::Folder { dir, backup_dir } => {
                put_path(&mut out, "dir", dir)?;
                put_path(&mut out, "backup", backup_dir)?;
            }
        }
        let l = &self.layout;
        put_path(&mut out, "sync", &l.sync_dir)?;
        put_path(&mut out, "u0", &l.u0_users)?;
        put_path(&mut out, "u10", &l.u10_users)?;
        if let Some(pc) = &l.pc_users {
            put_path(&mut out, "pc", pc)?;
        }
        for f in &self.files {
            let base = f.base.map_or("-".to_string(), |h| format!("{h:016x}"));
            put(&mut out, "file", &format!("{} {base} {}", f.kind.file_name(), f.bytes.len()))?;
            out.extend_from_slice(&f.bytes);
            out.push(b'\n');
            if let Some(opened) = &f.opened {
                put(&mut out, "opened", &opened.len().to_string())?;
                out.extend_from_slice(opened);
                out.push(b'\n');
            }
        }
        for op in &self.highlights {
            let (key, value) = op.to_line();
            put(&mut out, key, &value)?;
        }
        out.extend_from_slice(b"end\n");
        Ok(out)
    }

    /// Reads a draft file; `Err` says what is wrong with it.
    pub(crate) fn parse(b: &[u8]) -> Result<Draft, String> {
        let mut r = Reader { rest: b };
        let hl = match r.line()? {
            MAGIC => false,
            MAGIC_HL => true,
            _ => return Err("it is not a draft this version reads".into()),
        };
        let (mut at, mut shown, mut game, mut dir, mut backup) = (None, None, None, None, None);
        let (mut sync, mut u0, mut u10, mut pc) = (None, None, None, None);
        let (mut files, mut highlights) = (Vec::new(), Vec::new());
        loop {
            let l = r.line()?;
            if l == "end" {
                break;
            }
            let (key, value) = l.split_once(' ').ok_or("a line has no value")?;
            let path = || Some(PathBuf::from(value));
            match key {
                "time" => at = Some(NaiveDateTime::parse_from_str(value, TIME).map_err(|_| "its time is unreadable")?),
                "shown" => shown = Some(value.to_string()),
                "game" => game = Some(AccountId::from_key(value).ok_or("its account is unreadable")?),
                "dir" => dir = path(),
                "backup" => backup = path(),
                "sync" => sync = path(),
                "u0" => u0 = path(),
                "u10" => u10 = path(),
                "pc" => pc = path(),
                "file" => {
                    let (kind, base, len) = file_line(value)?;
                    files.push(DraftFile { kind, bytes: r.bytes(len)?, base, opened: None });
                }
                // The opened-from bytes of the file just before.
                "opened" => {
                    let len = value.parse().map_err(|_| "a file's length is unreadable")?;
                    match files.last_mut() {
                        Some(f) if f.opened.is_none() && f.base.is_some() => f.opened = Some(r.bytes(len)?),
                        _ => return Err("an opened line is out of place".into()),
                    }
                }
                // Format 3 only: in a format 2 draft they are a later build's lines.
                "hl-add" | "hl-remove" if hl => highlights.push(HlOp::of_line(key, value)?),
                // A later build's line (see `MAGIC`): skipped, with its bytes if it has any.
                _ => {
                    if let Some(n) = value.strip_prefix("bytes ") {
                        let n: usize = n.parse().map_err(|_| "an unknown line's length is unreadable")?;
                        r.bytes(n)?;
                    }
                }
            }
        }
        if !r.rest.is_empty() {
            return Err("it goes on after its end".into());
        }
        let source = match (game, dir, backup) {
            (Some(a), None, None) => SaveTarget::Game(a),
            (None, Some(dir), Some(backup_dir)) => SaveTarget::Folder { dir, backup_dir },
            _ => return Err("its source is unreadable".into()),
        };
        let (Some(sync_dir), Some(u0_users), Some(u10_users)) = (sync, u0, u10) else {
            return Err("its folders are missing".into());
        };
        let layout = Layout { sync_dir, u0_users, u10_users, pc_users: pc };
        let (Some(at), Some(shown)) = (at, shown) else { return Err("its time or name is missing".into()) };
        // A format 3 draft may hold Highlights edits alone.
        if files.is_empty() && (!hl || highlights.is_empty()) {
            return Err("it holds no files".into());
        }
        Ok(Draft { shown, at, source, layout, files, highlights })
    }
}

/// Why a drafted file is not restored.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Skip {
    /// The file as read now can't be edited: not understood, or not readable (why).
    Locked(String),
    /// The file was there when the draft was made and is gone now.
    Gone,
    /// The draft's bytes of it don't read as its format.
    Damaged,
    /// The file read now is in a version bankstander doesn't know, and read only.
    ReadOnly(String),
    /// The draft is in one version (`draft`), the file read now in another (`now`).
    Version { draft: String, now: String },
}

impl Skip {
    /// The dialog's line for file `kind`.
    pub(crate) fn line(&self, kind: FileKind) -> String {
        let name = kind.file_name();
        match self {
            Skip::Locked(why) => format!("{name} is not restored: it can't be edited now ({why})."),
            Skip::Gone => format!("{name} is not restored: the file is no longer there."),
            Skip::Damaged => format!("{name} is not restored: its draft is damaged."),
            Skip::ReadOnly(v) => format!("{name} is not restored: it is read only (version {v})."),
            Skip::Version { draft, now } => format!("{name} is not restored: the draft is version {draft}; the file is version {now} now."),
        }
    }
}

/// What a draft's source holds now, read afresh at start-up.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Found {
    /// Restore applies the files `apply` and `highlights` of the draft's Highlights edits
    /// (those the folder doesn't hold already; see [`hl_check`]) (not both none). Those
    /// the game changed since are
    /// in `merged` with what both changed (the clashes; none: a clean merge) when the
    /// draft holds their opened-from bytes; `changed`: another of them no longer matches
    /// the draft's hash, and goes back whole over the newer file (a draft without usable
    /// opened-from bytes: damaged). The files in `skip` are not applied, and why; nor are
    /// the Highlights edits but `highlights` (their files can't be edited now).
    Ready { changed: bool, apply: Vec<FileKind>, skip: Vec<(FileKind, Skip)>, merged: Vec<(FileKind, Vec<String>)>, highlights: usize },
    /// None of the drafted files nor Highlights edits can be applied, and why (for the
    /// files).
    Nothing(Vec<(FileKind, Skip)>),
    /// The source is gone: none of its files is there.
    Gone,
    /// None of its files could be read (root refused, say): why.
    Unreadable(String),
}

/// Compares `draft` with `now`, its restore target read afresh (see
/// [`Draft::restore_target`]). A drafted file is applied only where `now` read and
/// understood it, or where it is missing now and was missing then too: a locked or
/// missing file is never written (`Session::save`), so it is never made an edit either.
/// An old copy's account whose game holds none of the files is gone, and so is a game
/// source that holds none now when the draft has Highlights edits (they are never put
/// into a folder that is gone). An opened folder is gone when nothing of it (none of the
/// three files, no Highlights file) is read now and the folder itself is not there, or a
/// drafted file that was there is gone: one holding only Highlights, or nothing yet, is
/// there. The Highlights edits apply as [`hl_check`] says. The folder is taken to be there
/// (see [`check_in`]).
pub(crate) fn check(draft: &Draft, now: &Session) -> Found {
    check_in(draft, now, true)
}

/// [`check`], with `folder_there`: whether `now`'s source folder is there, for an opened
/// folder (not used for a game source).
pub(crate) fn check_in(draft: &Draft, now: &Session, folder_there: bool) -> Found {
    if now.nothing_read() {
        let why = FileKind::ALL.into_iter().find_map(|k| now.locked_reason(k)).unwrap_or_default();
        return Found::Unreadable(why.to_string());
    }
    let had_file = draft.files.iter().any(|f| f.base.is_some());
    let gone = match &now.source {
        SaveTarget::Game(_) => !now.read_any() && (now.source != draft.source || had_file || !draft.highlights.is_empty()),
        SaveTarget::Folder { .. } => !now.read_any() && now.highlights_base_files().is_empty() && (!folder_there || had_file || now.source != draft.source),
    };
    if gone {
        return Found::Gone;
    }
    let highlights = hl_check(draft, now).restore;
    let (mut apply, mut skip) = (Vec::new(), Vec::new());
    for f in &draft.files {
        let why = if let Some(r) = now.locked_reason(f.kind) {
            Some(Skip::Locked(r.to_string()))
        } else if now.original(f.kind).is_none() && f.base.is_some() {
            Some(Skip::Gone)
        } else if let Some(v) = now.read_only(f.kind) {
            Some(Skip::ReadOnly(v))
        } else if let Some((now, draft)) = now.version_clash(f.kind, &f.bytes) {
            Some(Skip::Version { draft, now })
        } else if !now.clone().apply_edits([(f.kind, f.bytes.as_slice())]).is_empty() {
            Some(Skip::Damaged)
        } else {
            None
        };
        match why {
            Some(w) => skip.push((f.kind, w)),
            None => apply.push(f.kind),
        }
    }
    if apply.is_empty() && highlights == 0 {
        return Found::Nothing(skip);
    }
    let (mut changed, mut merged) = (false, Vec::new());
    for f in draft.files.iter().filter(|f| apply.contains(&f.kind) && now.original(f.kind).map(hash) != f.base) {
        if f.opened.as_deref().is_some_and(|o| Some(hash(o)) != f.base) {
            log::warn!("draft: {}'s opened-from bytes don't match its hash; restored whole", f.kind.file_name());
        }
        match merge_base(f, now).and_then(|opened| now.clone().merge_draft(f.kind, opened, &f.bytes)) {
            Some(m) => merged.push((f.kind, m.clashes)),
            None => changed = true,
        }
    }
    Found::Ready { changed, apply, skip, merged, highlights }
}

/// The bytes `f`'s edits were made over, when the file as read `now` differs from them
/// and the draft holds them, so a restore can merge the two.
fn merge_base<'a>(f: &'a DraftFile, now: &Session) -> Option<&'a [u8]> {
    let opened = f.opened.as_deref()?;
    let differs = now.original(f.kind).is_some_and(|b| Some(hash(b)) != f.base);
    (differs && Some(hash(opened)) == f.base).then_some(opened)
}

/// Puts `draft`'s files `apply` back into `s`, its restore target read afresh, as
/// unsaved edits: a file the game changed since is merged with it where the draft holds
/// its opened-from bytes (what both changed takes the draft's, as Keep my changes does);
/// any other goes back whole. Then the draft's Highlights edits go back over the folder
/// as read now ([`Session::apply_highlight_ops`]). Returns the files whose bytes couldn't
/// be read back, and what became of the Highlights edits.
pub(crate) fn restore(draft: &Draft, s: &mut Session, apply: &[FileKind]) -> (Vec<FileKind>, crate::session::HlApplied) {
    let files: Vec<&DraftFile> = draft.files.iter().filter(|f| apply.contains(&f.kind)).collect();
    let whole: Vec<&DraftFile> = files.into_iter().filter(|f| merge_base(f, s).and_then(|o| s.merge_draft(f.kind, o, &f.bytes)).is_none()).collect();
    let bad = s.apply_edits(whole.iter().map(|f| (f.kind, f.bytes.as_slice())));
    (bad, s.apply_highlight_ops(&draft.highlights))
}

/// What [`Keeper::offer`] asks of the app this frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Offer {
    /// Nothing new to write.
    Idle,
    /// New edits, written in this many seconds (ask for a frame then).
    Wait(f64),
    /// Write them now ([`Keeper::flush`], off the UI thread).
    Due,
}

/// The latest unsaved session and how it is shown.
#[derive(Clone)]
struct Snapshot {
    ws: Workspace,
    shown: String,
}

#[derive(Default)]
struct State {
    /// The latest session with unsaved edits, as of the last frame.
    pending: Option<Snapshot>,
    /// The revision last written (or found unwritable): not written again.
    last: Option<u64>,
    /// The sources whose draft file this run wrote, while it is there. A draft from an
    /// earlier run is never this run's to remove on Save or Discard.
    written: Vec<SaveTarget>,
    /// Sessions of this revision or older were saved or discarded: never drafted again.
    floor: u64,
    /// The written draft is out of date though its revision isn't (a save's read-back
    /// changed the session's base files): written again.
    stale: bool,
    /// When the last periodic write was due (the frame clock), or the first offer.
    since: Option<f64>,
    /// How many periodic writes were started (offered [`Offer::Due`]).
    dues: usize,
    /// The last write failed (and it was told).
    failing: bool,
    /// What [`Keeper::take_failure`] says next.
    told: Option<Option<String>>,
    /// Drafted files a restore left out as read only (their version's "Continue" not
    /// known now), per source. The invariant (I2: never deleted): each is in every draft
    /// of that source written (`flush`, in place of the session's own bytes of that file)
    /// and is what is left of it when the session's edits are saved, discarded or edited
    /// back (`remove_own`), until it is applied into a session (`release`) or the user
    /// discards the draft at a start. So are the Highlights edits a restore couldn't put in
    /// because the folder couldn't be read then: in every draft written, beside the
    /// session's own, until they go in (`release`).
    held: Vec<Draft>,
    /// The held files of which this run's own edits were left out of a draft, told.
    held_told: Vec<(SaveTarget, FileKind)>,
    /// What [`Keeper::take_notice`] says next.
    notice: Option<String>,
}

/// Keeps the drafts, one per source: written by [`Keeper::flush`], removed after a save or
/// discard.
pub(crate) struct Keeper {
    dir: PathBuf,
    /// Held by every change to the file, so a save's removal can't cross a write.
    write: Mutex<()>,
    state: Mutex<State>,
}

impl Keeper {
    pub(crate) fn new(dir: PathBuf) -> Keeper {
        Keeper { dir, write: Mutex::new(()), state: Mutex::new(State::default()) }
    }

    fn path(&self, source: &SaveTarget) -> PathBuf {
        self.dir.join(file_name_of(source))
    }

    /// Whether a draft of `source` is in its own file.
    pub(crate) fn has_named(&self, source: &SaveTarget) -> bool {
        self.path(source).exists()
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn writing(&self) -> std::sync::MutexGuard<'_, ()> {
        self.write.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The drafts on disk, oldest first. One that doesn't read (damaged, or an earlier
    /// format) is moved aside (see [`Self::move_aside`]); one that can't be read at all is
    /// left as it is, logged.
    pub(crate) fn load(&self) -> Vec<Stored> {
        let mut found = Vec::new();
        let names = match std::fs::read_dir(&self.dir) {
            Ok(rd) => rd.filter_map(|e| e.ok()).map(|e| e.path()).collect::<Vec<_>>(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(e) => {
                log::warn!("drafts not listed: {e}");
                Vec::new()
            }
        };
        for path in names.into_iter().filter(|p| p.extension().is_some_and(|x| x == "bin")) {
            let bytes = match std::fs::read(&path) {
                Ok(b) => b,
                Err(e) => {
                    log::warn!("draft not read: {e}");
                    continue;
                }
            };
            match Draft::parse(&bytes) {
                Ok(draft) => found.push(Stored { draft }),
                Err(why) => Self::move_aside(&path, &why),
            }
        }
        found.sort_by_key(|s| s.draft.at);
        found
    }

    /// A draft file that doesn't read (`why`) is moved aside once as `<name>.damaged`,
    /// next to it (an older one there is replaced), never deleted; one line says so, and
    /// later starts see no draft. One that can't be moved stays as it is, logged at each
    /// start. The log names only the file (a hash of the source).
    fn move_aside(path: &Path, why: &str) {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let aside = path.with_file_name(format!("{name}.damaged"));
        match std::fs::rename(path, &aside) {
            Ok(()) => log::warn!("draft ignored: {why}; moved aside as {name}.damaged"),
            Err(e) => log::warn!("draft ignored: {why}; {name} could not be moved aside ({e}), kept as is"),
        }
    }

    /// Called every frame with the open session: keeps it if it has unsaved edits newer
    /// than the last draft (or, edited back to the files as opened, if its edits were
    /// kept: its draft goes), and says whether a periodic write is due (`now`: the frame
    /// clock, in seconds).
    pub(crate) fn offer(&self, ws: Option<&Workspace>, shown: impl FnOnce(&Workspace) -> String, now: f64) -> Offer {
        self.drop_replaced(ws);
        let mut st = self.state();
        let since = *st.since.get_or_insert(now);
        let kept = |w: &Workspace, st: &State| st.pending.as_ref().is_some_and(|p| p.ws.session.source == w.session.source);
        if let Some(w) = ws.filter(|w| (w.session.has_edits() || kept(w, &st)) && w.session.revision() > st.floor) {
            let rev = w.session.revision();
            if st.pending.as_ref().map(|p| p.ws.session.revision()) != Some(rev) {
                st.pending = Some(Snapshot { ws: w.snapshot(), shown: shown(w) });
            }
        }
        let new = st.pending.as_ref().is_some_and(|p| st.stale || st.last != Some(p.ws.session.revision()));
        if !new {
            return Offer::Idle;
        }
        let left = INTERVAL - (now - since);
        if left > 0.0 {
            return Offer::Wait(left);
        }
        st.since = Some(now);
        st.dues += 1;
        Offer::Due
    }

    /// How many periodic writes this keeper has started: counted in the frame that gives
    /// [`Offer::Due`], so a test can stop the frame clock there, however late the writer
    /// thread runs.
    #[cfg(test)]
    pub(crate) fn writes_started_for_test(&self) -> usize {
        self.state().dues
    }

    /// The kept session was edited back to the files as opened, and is no longer open
    /// (another account was opened, asking nothing, or it was closed): its draft goes now,
    /// before another session's edits take its place unwritten.
    fn drop_replaced(&self, ws: Option<&Workspace>) {
        let open = ws.map(|w| &w.session.source);
        let gone = |st: &State| {
            st.pending
                .as_ref()
                .filter(|p| Some(&p.ws.session.source) != open && !p.ws.session.has_edits())
                .map(|p| p.ws.session.source.clone())
        };
        if gone(&self.state()).is_none() {
            return;
        }
        // After a running write (the order `flush` takes the locks in), checked again.
        let _w = self.writing();
        let mut st = self.state();
        self.drop_edited_back(&mut st, open);
    }

    /// [`Self::drop_replaced`] with the locks held: the kept session, if it is edited back
    /// and not of `open`, goes with this run's draft of it.
    fn drop_edited_back(&self, st: &mut State, open: Option<&SaveTarget>) {
        let gone = st.pending.as_ref().filter(|p| Some(&p.ws.session.source) != open && !p.ws.session.has_edits()).map(|p| p.ws.session.source.clone());
        if let Some(source) = gone {
            st.pending = None;
            self.remove_own(st, &source);
        }
    }

    /// Writes the kept session's draft if it is newer than the last one; true if a draft
    /// was written. Edits that can't be encoded yet are not written (the older draft
    /// stays); edits back to the files as opened remove this run's draft.
    pub(crate) fn flush(&self) -> bool {
        let _w = self.writing();
        let snap = {
            let st = self.state();
            match &st.pending {
                Some(p) if st.stale || st.last != Some(p.ws.session.revision()) => p.clone(),
                _ => return false,
            }
        };
        let s = &snap.ws.session;
        let rev = s.revision();
        let files = match s.encode() {
            Ok(f) => f,
            Err(_) => {
                // The error quotes the user's text: the log doesn't.
                log::warn!("draft not written: an edit can't be written to the game's files yet");
                self.state().last = Some(rev);
                return false;
            }
        };
        let highlights = s.highlight_ops();
        if files.is_empty() && highlights.is_empty() {
            let mut st = self.state();
            self.remove_own(&mut st, &s.source);
            st.last = Some(rev);
            return false;
        }
        let mut draft = Draft {
            shown: snap.shown.clone(),
            at: chrono::Local::now().naive_local(),
            source: s.source.clone(),
            layout: snap.ws.layout.clone(),
            files: files.into_iter().map(|(kind, bytes)| DraftFile { kind, bytes, base: s.original(kind).map(hash), opened: s.original(kind).map(<[u8]>::to_vec) }).collect(),
            highlights,
        };
        // The invariant of `State::held`: each held file goes in, in place of the session's
        // own edits of that file, if any (that file is editable again, but the held edits
        // never went in: they can't be redone, the session's can be saved).
        {
            let mut st = self.state();
            let st = &mut *st;
            Self::drop_opposed_in(st, &draft.source, &draft.highlights);
            if let Some(held) = st.held.iter().find(|d| d.source == draft.source) {
                for h in &held.files {
                    if draft.files.iter().any(|f| f.kind == h.kind) {
                        log::warn!("draft: {} keeps its held edits, not this run's", h.kind.file_name());
                        // Told once per file: a crash would lose this run's edits of it.
                        let told = (draft.source.clone(), h.kind);
                        if !st.held_told.contains(&told) {
                            st.held_told.push(told);
                            st.notice = Some(format!(
                                "Your changes to {} aren't kept as a draft: it keeps the changes drafted before, which couldn't be put back then. Save to keep yours.",
                                h.kind.file_name()
                            ));
                        }
                    }
                    draft.files.retain(|f| f.kind != h.kind);
                    draft.files.push(h.clone());
                }
                for op in &held.highlights {
                    if !draft.highlights.contains(op) {
                        draft.highlights.push(op.clone());
                    }
                }
            }
        }
        let bytes = match draft.to_bytes() {
            Ok(b) => b,
            Err(e) => {
                // Not a failure a retry would mend.
                log::warn!("draft not written: {e}");
                self.state().last = Some(rev);
                return false;
            }
        };
        let written = write_atomic(&self.path(&draft.source), &bytes);
        let mut st = self.state();
        match written {
            Ok(()) => {
                st.last = Some(rev);
                if !st.written.contains(&draft.source) {
                    st.written.push(draft.source);
                }
                st.stale = false;
                if std::mem::take(&mut st.failing) {
                    st.told = Some(None);
                }
                true
            }
            Err(e) => {
                // `last` stays as it was, so the next flush tries again.
                log::warn!("draft not written (will retry): {e}");
                if !std::mem::replace(&mut st.failing, true) {
                    st.told = Some(Some(e.to_string()));
                }
                false
            }
        }
    }

    /// News of the periodic writes, once each: `Some(Some(why))` after the first failed
    /// write of a run of failures, `Some(None)` after the next one that worked, else
    /// `None`.
    pub(crate) fn take_failure(&self) -> Option<Option<String>> {
        self.state().told.take()
    }

    /// Removes `source`'s draft file if this run wrote it; with files held for it, the
    /// file keeps only those (a failed write leaves it as it was: never deleted).
    fn remove_own(&self, st: &mut State, source: &SaveTarget) {
        if let Some(i) = st.written.iter().position(|s| s == source) {
            st.written.remove(i);
            match st.held.iter().find(|d| d.source == *source) {
                Some(held) => {
                    if let Err(e) = held.to_bytes().map_err(io::Error::other).and_then(|b| write_atomic(&self.path(source), &b)) {
                        log::warn!("draft not rewritten with only its read-only files: {e}");
                    }
                }
                None => Self::delete_file(&self.path(source)),
            }
        }
    }

    /// A note for the user, once: this session's edits of a held file were left out of
    /// its draft (see `flush`).
    pub(crate) fn take_notice(&self) -> Option<String> {
        self.state().notice.take()
    }

    /// The files held for `source` (see `State::held`), as a draft, if any.
    pub(crate) fn held_of(&self, source: &SaveTarget) -> Option<Draft> {
        self.state().held.iter().find(|d| d.source == *source).cloned()
    }

    /// The held files `kinds` (and the held Highlights edits, with `highlights`) are in
    /// `w`, the open session of their source, now (applied): no longer held. `w` is kept as the session to draft at the next write (`shown`: its
    /// name), so no write meanwhile has neither them nor the session's copy of them; a
    /// write already running ends first (the `write` lock). A kept session of another
    /// source edited back goes first, with its draft (as `drop_replaced`).
    pub(crate) fn release(&self, w: &Workspace, shown: String, kinds: &[FileKind], highlights: bool) {
        let _w = self.writing();
        let mut st = self.state();
        let source = &w.session.source;
        self.drop_edited_back(&mut st, Some(source));
        for d in st.held.iter_mut().filter(|d| d.source == *source) {
            d.files.retain(|f| !kinds.contains(&f.kind));
            if highlights {
                d.highlights.clear();
            }
        }
        st.held.retain(|d| !d.files.is_empty() || !d.highlights.is_empty());
        st.pending = Some(Snapshot { ws: w.snapshot(), shown });
        st.stale = true;
    }

    /// A restore into `source` left out `draft`'s files `kinds` as read only, and with
    /// `highlights` its Highlights edits (the folder couldn't be read): they stay drafted
    /// (see `State::held`).
    pub(crate) fn hold(&self, draft: &Draft, source: &SaveTarget, kinds: &[FileKind], highlights: bool) {
        let files: Vec<DraftFile> = draft.files.iter().filter(|f| kinds.contains(&f.kind)).cloned().collect();
        let highlights = if highlights { draft.highlights.clone() } else { Vec::new() };
        if files.is_empty() && highlights.is_empty() {
            return;
        }
        let mut st = self.state();
        // Added to what is held for it already (a draft kept for later, then another
        // restored), a file in place of its older held edits.
        match st.held.iter_mut().find(|d| d.source == *source) {
            Some(d) => {
                for f in files {
                    d.files.retain(|h| h.kind != f.kind);
                    d.files.push(f);
                }
                for op in highlights {
                    if !d.highlights.contains(&op) {
                        d.highlights.push(op);
                    }
                }
            }
            None => st.held.push(Draft { source: source.clone(), files, highlights, ..draft.clone() }),
        }
    }

    /// The held Highlights edits of `source` of an entry the session edited since
    /// (`ops`, its own edits) go: the session's edit, the newer, wins.
    pub(crate) fn drop_opposed(&self, source: &SaveTarget, ops: &[HlOp]) {
        let mut st = self.state();
        Self::drop_opposed_in(&mut st, source, ops);
    }

    fn drop_opposed_in(st: &mut State, source: &SaveTarget, ops: &[HlOp]) {
        for d in st.held.iter_mut().filter(|d| d.source == *source) {
            d.highlights.retain(|h| {
                let opposed = ops.iter().any(|o| crate::session::hl_same_entry(o.edit(), h.edit()));
                if opposed {
                    log::info!("draft: a held Highlights change goes: the session changed that entry since");
                }
                !opposed
            });
        }
        st.held.retain(|d| !d.files.is_empty() || !d.highlights.is_empty());
    }

    fn delete_file(path: &Path) {
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => log::warn!("draft not removed: {e}"),
        }
    }

    /// After every write of a save of `source` at `revision` succeeded (on the job's
    /// thread, so it holds even if the app never sees the result): its edits are on
    /// disk, so a draft of them goes. Edits made after that revision stay drafted.
    pub(crate) fn saved(&self, source: &SaveTarget, revision: u64) {
        self.forget(source, revision);
    }

    /// The open session of `source` at `revision` is being discarded: its draft goes.
    pub(crate) fn discarded(&self, source: &SaveTarget, revision: u64) {
        self.forget(source, revision);
    }

    fn forget(&self, source: &SaveTarget, revision: u64) {
        let _w = self.writing();
        let mut st = self.state();
        st.floor = st.floor.max(revision);
        if st.pending.as_ref().is_some_and(|p| p.ws.session.source == *source && p.ws.session.revision() <= revision) {
            st.pending = None;
        }
        let newer = st.pending.as_ref().is_some_and(|p| p.ws.session.source == *source) && st.last.is_some_and(|r| r > revision);
        if !newer {
            self.remove_own(&mut st, source);
        }
    }

    /// Some of `w`'s edits were dropped without a save (a restore's Discard of the ticked
    /// files) and others remain: its draft is written now, so the dropped edits are never
    /// offered back after a crash.
    pub(crate) fn write_now(&self, w: &Workspace, shown: String) {
        {
            let mut st = self.state();
            st.pending = Some(Snapshot { ws: w.snapshot(), shown });
            st.stale = true;
        }
        self.flush();
    }

    /// The open session's base files changed without an edit (a save's read-back while
    /// it was edited further): its draft is written again with the new hashes.
    pub(crate) fn refresh(&self) {
        // After a running write, so it can't clear `stale` for the old hashes.
        let _w = self.writing();
        let mut st = self.state();
        st.pending = None;
        st.stale = true;
    }

    /// `stored`, read from disk, was restored as the open session's edits (`revision`,
    /// of `source`): it is now this run's, removed by a Save or Discard. One restored into
    /// another source (an old copy's, into its account's game) is first written under
    /// `source`'s name, then its old file goes; if that write fails the old file stays,
    /// and the next flush writes the draft again.
    pub(crate) fn adopt(&self, stored: &Stored, source: &SaveTarget, revision: u64) {
        let _w = self.writing();
        if stored.draft.source != *source {
            // The source's own file may hold newer edits: never written over.
            if self.path(source).exists() {
                log::warn!("draft not moved: its source already has a draft file");
                return;
            }
            let draft = Draft { source: source.clone(), ..stored.draft.clone() };
            let moved = draft.to_bytes().map_err(io::Error::other).and_then(|b| write_atomic(&self.path(source), &b));
            match moved {
                Ok(()) => Self::delete_file(&self.path(&stored.draft.source)),
                Err(e) => {
                    log::warn!("draft not moved to its new file (will retry): {e}");
                    return;
                }
            }
        }
        let mut st = self.state();
        if !st.written.contains(source) {
            st.written.push(source.clone());
        }
        st.last = Some(revision);
    }

    /// "Use the game's": `stored` without its edits to `drop`, written in place of it under
    /// its source's name, so a crash doesn't ask about them again. With nothing left it is removed. If the write fails, the draft stays as
    /// it was (logged): edits are kept rather than lost.
    pub(crate) fn drop_files(&self, stored: &Stored, drop: &[FileKind]) -> Stored {
        let mut draft = stored.draft.clone();
        draft.files.retain(|f| !drop.contains(&f.kind));
        if draft.files.is_empty() && draft.highlights.is_empty() {
            self.remove(stored);
            return Stored { draft };
        }
        let _w = self.writing();
        let path = self.path(&draft.source);
        match draft.to_bytes().map_err(io::Error::other).and_then(|b| write_atomic(&path, &b)) {
            Ok(()) => Stored { draft },
            Err(e) => {
                log::warn!("draft not rewritten without the dropped edits: {e}");
                Stored { draft: stored.draft.clone() }
            }
        }
    }

    /// "Discard draft": deletes `stored`'s file, whoever wrote it.
    pub(crate) fn remove(&self, stored: &Stored) {
        let _w = self.writing();
        let source = &stored.draft.source;
        self.state().written.retain(|s| s != source);
        Self::delete_file(&self.path(source));
    }
}

static INSTALLED: OnceLock<Arc<Keeper>> = OnceLock::new();

/// Makes `k` the keeper the Android lifecycle hook and the restart path write.
pub(crate) fn install(k: Arc<Keeper>) {
    let _ = INSTALLED.set(k);
}

/// The installed keeper (see [`install`]), if any: the restart writes its draft.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub(crate) fn installed() -> Option<&'static Keeper> {
    INSTALLED.get().map(|k| k.as_ref())
}

/// Writes the installed keeper's draft (Android: the activity pauses or stops).
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub(crate) fn flush_installed() {
    if installed().is_some_and(Keeper::flush) {
        log::info!("draft written");
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use chrono::NaiveDate;
    use osrs_formats::SwapLine;
    use osrs_sync::Place;

    use crate::test_support::{session_with, PREFS, SWAPS, SWAPS_ALT};

    pub(crate) fn scratch(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join("bankstander-drafts").join(format!("{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn sample() -> Draft {
        Draft {
            shown: "Test Main · Personal".into(),
            at: NaiveDate::from_ymd_opt(2026, 12, 9).unwrap().and_hms_opt(18, 52, 4).unwrap(),
            source: SaveTarget::Game(AccountId::fixture(Place::U0)),
            layout: Layout::android_default(),
            files: vec![
                DraftFile { kind: FileKind::EntrySwaps, bytes: b"1\nA,B\n\nwith\nbreaks\n".to_vec(), base: Some(hash(SWAPS)), opened: Some(SWAPS.to_vec()) },
                DraftFile { kind: FileKind::Preferences2, bytes: PREFS.to_vec(), base: None, opened: None },
            ],
            highlights: Vec::new(),
        }
    }

    fn same(a: &Draft, b: &Draft) {
        assert_eq!((&a.shown, a.at, &a.source, &a.files, &a.highlights), (&b.shown, b.at, &b.source, &b.files, &b.highlights));
        let (la, lb) = (&a.layout, &b.layout);
        assert_eq!((&la.sync_dir, &la.u0_users, &la.u10_users, &la.pc_users), (&lb.sync_dir, &lb.u0_users, &lb.u10_users, &lb.pc_users));
    }

    #[test]
    fn draft_round_trip() {
        let d = sample();
        same(&Draft::parse(&d.to_bytes().unwrap()).unwrap(), &d);
        let mut f = sample();
        f.source = SaveTarget::Folder { dir: "/w/stuff".into(), backup_dir: "/w/osrs_backups/stuff".into() };
        f.layout.pc_users = Some(PathBuf::from(r"C:\Users\x\AppData\Local\Jagex\Old School Runescape\users"));
        same(&Draft::parse(&f.to_bytes().unwrap()).unwrap(), &f);
    }

    /// Drafts are format 2 (or 3, with Highlights edits; any other first line doesn't
    /// read: the draft is ignored like a damaged one); an `opened` line belongs after a
    /// file.
    #[test]
    fn only_format_2_drafts_read() {
        let v2 = sample().to_bytes().unwrap();
        assert!(v2.starts_with(b"bankstander draft 2\n"));
        let mut v1 = v2.clone();
        v1[b"bankstander draft ".len()] = b'1';
        assert!(Draft::parse(&v1).is_err());
        let stray = String::from_utf8_lossy(&v2).replacen("time ", "opened 0\n\ntime ", 1);
        assert!(Draft::parse(stray.as_bytes()).is_err(), "an opened line before any file");
    }

    #[test]
    fn damaged_drafts_are_refused() {
        let good = sample().to_bytes().unwrap();
        // Cut inside the opened-from bytes too.
        let opened_at = good.windows(7).position(|w| w == b"opened ").unwrap();
        let longer = [good.clone(), b"x".to_vec()].concat();
        let bad: [&[u8]; 5] = [&good[..good.len() - 1], &good[..good.len() / 2], b"something else\n", &longer, &good[..opened_at + 20]];
        for bad in bad {
            assert!(Draft::parse(bad).is_err());
        }
    }

    /// A later build's line this build doesn't know (`future 1`) is skipped: the draft
    /// still reads, with the same files.
    #[test]
    fn a_draft_with_an_unknown_line_still_reads() {
        let d = sample();
        same(&Draft::parse(&insert_before(&d.to_bytes().unwrap(), b"time ", b"future 1\n")).unwrap(), &d);
    }

    /// `bytes` with `extra` put in before the first `at`.
    fn insert_before(bytes: &[u8], at: &[u8], extra: &[u8]) -> Vec<u8> {
        let i = bytes.windows(at.len()).position(|w| w == at).unwrap();
        [&bytes[..i], extra, &bytes[i..]].concat()
    }

    /// An unknown line whose value is `bytes <n>` is followed by `n` bytes (and a line
    /// break), skipped with it.
    #[test]
    fn an_unknown_line_with_bytes_is_skipped() {
        let d = sample();
        let good = d.to_bytes().unwrap();
        same(&Draft::parse(&insert_before(&good, b"file ", b"blob bytes 3\nxyz\n")).unwrap(), &d);
        // Its bytes may hold anything, a line that reads as `end` included.
        same(&Draft::parse(&insert_before(&good, b"file ", b"blob bytes 4\nend\n\n")).unwrap(), &d);
        // Cut short inside them: refused.
        let at = good.windows(5).position(|w| w == b"file ").unwrap();
        assert!(Draft::parse(&[&good[..at], b"blob bytes 99\nxy"].concat()).is_err());
    }

    /// The u0 fixtures as the open session, in a layout whose game folder is the fixtures'.
    pub(crate) fn open() -> Workspace {
        Workspace::new(session_with(&[(FileKind::EntrySwaps, SWAPS), (FileKind::EntrySwapsAlt, SWAPS_ALT), (FileKind::Preferences2, PREFS)]), Layout::android_default(), None)
    }

    pub(crate) fn edit(w: &mut Workspace, name: &str) {
        crate::test_support::edit_swaps(&mut w.session, false, |f| f.upsert(SwapLine::from_csv(&format!("{name},Drop"))));
    }

    /// The one draft on disk.
    fn only(k: &Keeper) -> Draft {
        let mut all = k.load();
        assert_eq!(all.len(), 1, "one draft");
        all.remove(0).draft
    }

    pub(crate) fn shown(_: &Workspace) -> String {
        "Test Main · Personal".into()
    }

    /// The Highlights read beside the open files are no part of its draft: an edited
    /// session writes the same draft whatever its Highlights read as (the draft format
    /// changes only once Highlights can be edited).
    #[test]
    fn drafts_unchanged_by_highlights() {
        let mut w = open();
        edit(&mut w, "Zz one");
        let written = |w: &Workspace, tag: &str| {
            let k = Keeper::new(scratch(tag));
            k.write_now(w, shown(w));
            let mut d = only(&k);
            d.at = NaiveDate::from_ymd_opt(2026, 12, 28).unwrap().and_hms_opt(9, 0, 0).unwrap();
            d.to_bytes().unwrap()
        };
        let plain = written(&w, "hl-none");
        let line = br#"{"6":["2|Banker||||||||||"]}"#;
        let tags = osrs_formats::Highlights::from_files([("groups_hl.json", line.as_slice())]);
        assert_eq!(tags.tags.len(), 1);
        let files = [(osrs_sync::RelName::new("Highlights/groups_hl.json").unwrap(), line.to_vec())].into_iter().collect();
        w.session.reload_highlights(crate::session::HighlightsRead::Read(tags), files);
        assert_eq!(written(&w, "hl-read"), plain, "with Highlights read");
        w.session.reload_highlights(crate::session::HighlightsRead::Unreadable("could not read Highlights".into()), osrs_sync::FileSet::new());
        assert_eq!(written(&w, "hl-unreadable"), plain, "with Highlights unreadable");
    }

    /// A format 2 draft as this build's Phase 4 wrote it, byte for byte: a game's
    /// entryswaps edited over the file as opened, and an entryswapsalt that wasn't there.
    const PHASE4_DRAFT: &[u8] = b"bankstander draft 2\ntime 2026-12-09T18:52:04\nshown Test Main \xc2\xb7 Personal\ngame u0-5555555555555555555\nsync /s/sync\nu0 /s/u0\nu10 /s/u10\npc /s/pc\nfile entryswaps.dat 07f8bc07b4ba5002 18\n1\nZz drafted,Drop\n\nopened 2\n1\n\nfile entryswapsalt.dat - 6\n1\nA,B\n\nend\n";

    /// The draft [`PHASE4_DRAFT`] holds.
    fn phase4_draft() -> Draft {
        Draft {
            shown: "Test Main · Personal".into(),
            at: NaiveDate::from_ymd_opt(2026, 12, 9).unwrap().and_hms_opt(18, 52, 4).unwrap(),
            source: SaveTarget::Game(AccountId::fixture(Place::U0)),
            layout: Layout { sync_dir: "/s/sync".into(), u0_users: "/s/u0".into(), u10_users: "/s/u10".into(), pc_users: Some("/s/pc".into()) },
            files: vec![
                DraftFile { kind: FileKind::EntrySwaps, bytes: b"1\nZz drafted,Drop\n".to_vec(), base: Some(hash(b"1\n")), opened: Some(b"1\n".to_vec()) },
                DraftFile { kind: FileKind::EntrySwapsAlt, bytes: b"1\nA,B\n".to_vec(), base: None, opened: None },
            ],
            highlights: Vec::new(),
        }
    }

    /// A draft written before drafts held Highlights edits reads as it did, with none, and
    /// this build writes the same draft to the same bytes.
    #[test]
    fn phase4_draft_reads_unchanged() {
        let d = Draft::parse(PHASE4_DRAFT).unwrap();
        same(&d, &phase4_draft());
        assert!(d.highlights.is_empty());
        assert_eq!(d.to_bytes().unwrap(), PHASE4_DRAFT);
    }

    fn add(file: &str, line: &str) -> HlOp {
        HlOp::Add(LineEdit { file: file.into(), line: line.into() })
    }

    fn remove(file: &str, line: &str) -> HlOp {
        HlOp::Remove(LineEdit { file: file.into(), line: line.into() })
    }

    /// A draft with no Highlights edits stays format 2, byte for byte as before: written
    /// from a session with file edits only, and from one whose Highlights edit was undone.
    #[test]
    fn no_highlights_stays_format_2() {
        let bytes = phase4_draft().to_bytes().unwrap();
        assert_eq!(bytes, PHASE4_DRAFT);
        let k = Keeper::new(scratch("hl-format-2"));
        let mut w = open();
        edit(&mut w, "Zz one");
        k.write_now(&w, shown(&w));
        let plain = std::fs::read(k.path(&w.session.source)).unwrap();
        assert!(plain.starts_with(b"bankstander draft 2\n"));
        assert_eq!(only(&k).highlights, []);
        assert_eq!(w.session.mark_tile(2934, 3282, 0), Ok(true));
        w.session.undo();
        k.write_now(&w, shown(&w));
        let back = std::fs::read(k.path(&w.session.source)).unwrap();
        assert!(back.starts_with(b"bankstander draft 2\n"), "a Highlights edit undone: format 2");
        assert!(!back.windows(3).any(|x| x == b"hl-"));
    }

    /// A draft with Highlights edits is format 3 and reads back with them; one may hold
    /// them alone. The keeper drafts a session's Highlights edits, alone or with file
    /// edits, at every write as it does the files'.
    #[test]
    fn format_3_round_trip() {
        let mut d = phase4_draft();
        d.highlights = vec![add("groups_hl.json", "2|Testwick Clerk|Talk-to||Bank||||||"), remove("50_50_thl.json", "1,3,5"), add("50_50_thl.json", "0,4,5")];
        let bytes = d.to_bytes().unwrap();
        assert!(bytes.starts_with(b"bankstander draft 3\n"));
        let text = String::from_utf8(bytes.clone()).unwrap();
        assert!(text.contains("\nhl-add [\"groups_hl.json\",\"2|Testwick Clerk|Talk-to||Bank||||||\"]\nhl-remove [\"50_50_thl.json\",\"1,3,5\"]\n"), "{text}");
        same(&Draft::parse(&bytes).unwrap(), &d);
        d.files.clear();
        same(&Draft::parse(&d.to_bytes().unwrap()).unwrap(), &d);
        // Neither files nor Highlights edits: not a draft.
        d.highlights.clear();
        assert!(Draft::parse(&d.to_bytes().unwrap()).is_err());
        // A format 2 draft never takes Highlights lines: they are a later build's.
        let v2 = insert_before(PHASE4_DRAFT, b"end\n", b"hl-add [\"groups_hl.json\",\"x\"]\n");
        assert_eq!(Draft::parse(&v2).unwrap().highlights, []);

        let k = Keeper::new(scratch("hl-format-3"));
        let mut w = open();
        assert_eq!(w.session.mark_tile(2934, 3282, 0), Ok(true));
        assert!(k.offer(Some(&w), shown, 0.0) != Offer::Idle, "Highlights edits alone are offered");
        assert!(k.flush(), "and written");
        let d = only(&k);
        assert_eq!((d.files.len(), d.highlights.clone()), (0, w.session.highlight_ops()));
        assert_eq!(d.highlights.len(), 1);
        edit(&mut w, "Zz two");
        k.write_now(&w, shown(&w));
        let d = only(&k);
        assert_eq!((d.files.len(), d.highlights.len()), (1, 1));
        // Edited back: the draft goes, as for files.
        w.session.undo();
        w.session.undo();
        k.write_now(&w, shown(&w));
        assert!(k.load().is_empty());
    }

    /// A lone remove kept for a file the folder lacks for the moment changes no file
    /// (nothing to save) but is drafted: closing the app never loses it.
    #[test]
    fn lone_kept_remove_is_drafted() {
        use crate::session::HighlightsRead;
        let k = Keeper::new(scratch("hl-kept-remove"));
        let mut w = open();
        let file = br#"{"6":["1,3,5"]}"#.to_vec();
        let set: osrs_sync::FileSet = [(osrs_sync::RelName::new("Highlights/50_50_thl.json").unwrap(), file.clone())].into_iter().collect();
        w.session.reload_highlights(HighlightsRead::Read(osrs_formats::Highlights::from_files([("50_50_thl.json", file.as_slice())])), set);
        let HighlightsRead::Read(h) = &*w.session.highlights() else { panic!("unreadable") };
        let key = h.markers[0].key.clone();
        assert_eq!(w.session.unmark(&key), Ok(true));
        w.session.rebase_highlights(HighlightsRead::Read(osrs_formats::Highlights::default()), osrs_sync::FileSet::new());
        assert!(w.session.dirty().is_empty(), "nothing to save while it is missing");
        assert_eq!(w.session.highlight_ops().len(), 1);
        assert!(k.offer(Some(&w), shown, 0.0) != Offer::Idle, "offered");
        assert!(k.flush(), "and written");
        assert_eq!(only(&k).highlights, w.session.highlight_ops());
    }

    /// An older build, whose reader knows format 2 only, moves a format 3 draft aside once
    /// as `.damaged` and applies none of it. Checked on this build's path for a first line
    /// it doesn't know, which is the format 2 reader's unchanged: `parse` refuses any first
    /// line but the ones it knows before reading a line more, and `load` moves a draft that
    /// doesn't read aside. A format 3 draft's first line is not format 2's, so that reader
    /// refuses it the same way. (With format 2's first line it would have skipped the
    /// Highlights lines as unknown and restored the files alone: why the version is new.)
    #[test]
    fn format_3_moved_aside_by_v2_reader() {
        let mut d = phase4_draft();
        d.highlights = vec![add("groups_hl.json", "2|Testwick Clerk||||||||||")];
        let v3 = d.to_bytes().unwrap();
        assert!(!v3.starts_with(format!("{MAGIC}\n").as_bytes()), "not format 2's first line");
        // A later format, as format 3 is to an older build.
        let later = [b"bankstander draft 4".as_slice(), &v3[MAGIC_HL.len()..]].concat();
        assert!(Draft::parse(&later).is_err());
        let dir = scratch("hl-v2-reader");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(file_name_of(&d.source));
        std::fs::write(&path, &later).unwrap();
        let k = Keeper::new(dir.clone());
        assert!(k.load().is_empty(), "nothing of it offered");
        assert!(!path.exists());
        let aside = dir.join(format!("{}.damaged", file_name_of(&d.source)));
        assert_eq!(std::fs::read(&aside).unwrap(), later, "moved aside whole");
        assert!(k.load().is_empty(), "and once");
        assert_eq!(std::fs::read(&aside).unwrap(), later);
        // Format 2's first line over the format 3 body: the files alone would come back.
        let as_v2 = [MAGIC.as_bytes(), &v3[MAGIC_HL.len()..]].concat();
        let read = Draft::parse(&as_v2).unwrap();
        assert_eq!((read.files.len(), read.highlights.len()), (2, 0));
    }

    /// A Highlights line naming a file the folder can't hold (a path out of it, any other
    /// name) makes the draft damaged: moved aside, none of it applied.
    #[test]
    fn hl_line_naming_another_file_is_damaged() {
        let mut d = phase4_draft();
        d.highlights = vec![add("groups_hl.json", "2|Testwick Clerk||||||||||")];
        let good = d.to_bytes().unwrap();
        for name in ["../x", "../50_50_thl.json", "x/groups_hl.json", "notes.txt", ""] {
            let line = format!("hl-remove {}\n", serde_json::to_string(&[name, "1,3,5"]).unwrap());
            assert!(Draft::parse(&insert_before(&good, b"end\n", line.as_bytes())).is_err(), "{name}");
        }
        let dir = scratch("hl-bad-name");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(file_name_of(&d.source));
        std::fs::write(&path, insert_before(&good, b"end\n", b"hl-add [\"../x\",\"1\"]\n")).unwrap();
        assert!(Keeper::new(dir.clone()).load().is_empty());
        assert!(!path.exists(), "moved aside");
    }

    /// A held Highlights edit of an entry the session edits since goes: the session's
    /// edit wins, and undoing it never brings the held one back.
    #[test]
    fn session_edit_wins_over_a_held_op() {
        let k = Keeper::new(scratch("hl-held-opposed"));
        let mut w = open();
        let line = osrs_formats::tag_line("Testwick Clerk", &["Talk-to"]).unwrap();
        let mut held = phase4_draft();
        held.source = w.session.source.clone();
        held.files.clear();
        held.highlights = vec![add("groups_hl.json", &line), add("50_50_thl.json", "1,3,5")];
        k.hold(&held, &w.session.source, &[], true);
        assert_eq!(w.session.mark_tile(2934, 3282, 0), Ok(true));
        k.write_now(&w, shown(&w));
        assert_eq!(only(&k).highlights.len(), 3, "held beside the session's own");
        // The session tags the same NPC (padded alike or not): the held tag goes.
        assert_eq!(w.session.tag_all("Testwick Clerk", &["Talk-to", ""]), Ok(true));
        k.write_now(&w, shown(&w));
        assert_eq!(only(&k).highlights.len(), 3);
        w.session.undo();
        k.write_now(&w, shown(&w));
        let d = only(&k);
        assert!(!d.highlights.iter().any(|op| op.edit().file == "groups_hl.json"), "{:?}", d.highlights);
        assert_eq!(k.held_of(&w.session.source).unwrap().highlights, [add("50_50_thl.json", "1,3,5")]);
    }

    /// Any character of a line round-trips: a line break, quotes, a backslash, a bracket,
    /// text in other scripts; the draft stays one line per edit.
    #[test]
    fn line_break_in_line_escaped() {
        let mut d = phase4_draft();
        d.highlights = vec![add("groups_hl.json", "2|Two\nlines \"quoted\" \\ ] end"), remove("50_50_thl.json", "ünïcödé|\u{2028}|\r")];
        let bytes = d.to_bytes().unwrap();
        let text = String::from_utf8(bytes.clone()).unwrap();
        assert_eq!(text.lines().filter(|l| l.starts_with("hl-")).count(), 2);
        assert!(text.lines().any(|l| l == r#"hl-add ["groups_hl.json","2|Two\nlines \"quoted\" \\ ] end"]"#), "{text}");
        same(&Draft::parse(&bytes).unwrap(), &d);
        // A line that isn't two strings: refused.
        for bad in [&b"hl-add [\"groups_hl.json\"]\n"[..], b"hl-add groups_hl.json x\n", b"hl-remove [\"a\",\"b\",\"c\"]\n"] {
            assert!(Draft::parse(&insert_before(&bytes, b"end\n", bad)).is_err());
        }
    }

    #[test]
    fn written_when_dirty_never_when_clean() {
        let k = Keeper::new(scratch("dirty-clean"));
        let mut w = open();
        assert_eq!(k.offer(Some(&w), shown, 0.0), Offer::Idle);
        assert_eq!(k.offer(Some(&w), shown, 100.0), Offer::Idle, "clean: never due");
        assert!(!k.flush());
        assert!(k.load().is_empty());
        edit(&mut w, "Zz one");
        assert_eq!(k.offer(Some(&w), shown, 100.0), Offer::Due, "the interval since the first offer is over");
        assert!(k.flush());
        let d = only(&k);
        assert_eq!(d.source, w.session.source);
        assert_eq!(d.files.len(), 1);
        assert_eq!(d.files[0].kind, FileKind::EntrySwaps);
        assert_eq!(d.files[0].bytes, w.session.encode().unwrap()[0].1);
        assert_eq!(d.files[0].base, Some(hash(SWAPS)));
    }

    /// I2 invariant: a held file stays in every draft of its source until it is applied
    /// (released) or discarded, whatever the session does with that file meanwhile: an
    /// edit of it (it became editable, was reopened or read again, now in another version)
    /// never takes its place in the draft; saved or discarded, the held file is what is left.
    #[test]
    fn held_files_stay_in_every_draft_until_released() {
        let k = Keeper::new(scratch("held-invariant"));
        let mut w = open();
        let held = Draft { files: vec![DraftFile { kind: FileKind::EntrySwaps, bytes: b"held bytes".to_vec(), base: Some(1), opened: None }], ..sample() };
        let held = Draft { source: w.session.source.clone(), ..held };
        k.hold(&held, &w.session.source, &[FileKind::EntrySwaps], false);
        // The session edits that very file (editable now).
        edit(&mut w, "Zz mine");
        k.offer(Some(&w), shown, 0.0);
        assert!(k.flush());
        let swaps = |d: &Draft| d.files.iter().find(|f| f.kind == FileKind::EntrySwaps).map(|f| f.bytes.clone());
        assert_eq!(swaps(&only(&k)).as_deref(), Some(&b"held bytes"[..]), "the held file, not the session's");
        // Saved: what is left is the held file.
        k.saved(&w.session.source, w.session.revision());
        assert_eq!(swaps(&only(&k)).as_deref(), Some(&b"held bytes"[..]));
        // Released (applied into a session): no longer held, so a save removes the draft.
        let mut w2 = open();
        edit(&mut w2, "Zz applied");
        k.release(&w2, "Shown".into(), &[FileKind::EntrySwaps], false);
        assert!(k.flush(), "the session that holds them is drafted at the next write");
        assert!(swaps(&only(&k)).is_some_and(|b| b != b"held bytes"), "the session's own bytes now");
        k.saved(&w2.session.source, w2.session.revision());
        assert!(k.load().is_empty(), "nothing held: the draft goes");
    }

    /// Task 3 Minor 2: the session's own edits of a held file are left out of the draft
    /// (the held ones win): the user is told once per file, not on every write.
    #[test]
    fn own_edits_of_a_held_file_left_out_are_told_once() {
        let k = Keeper::new(scratch("held-told"));
        let mut w = open();
        let held = Draft { files: vec![DraftFile { kind: FileKind::EntrySwaps, bytes: b"held bytes".to_vec(), base: Some(1), opened: None }], ..sample() };
        let held = Draft { source: w.session.source.clone(), ..held };
        k.hold(&held, &w.session.source, &[FileKind::EntrySwaps], false);
        assert_eq!(k.take_notice(), None);
        edit(&mut w, "Zz mine");
        k.offer(Some(&w), shown, 0.0);
        assert!(k.flush());
        let note = k.take_notice().expect("told");
        assert!(note.contains("entryswaps.dat") && note.contains("Save"), "{note}");
        assert_eq!(k.take_notice(), None, "once");
        edit(&mut w, "Zz more");
        k.offer(Some(&w), shown, 100.0);
        assert!(k.flush());
        assert_eq!(k.take_notice(), None, "not again for the same file");
    }

    /// Task 3 Minor 1: an account edited back (its draft still on disk until the next
    /// write), then another opened whose held files apply (`release`): the first one's
    /// draft goes, never offered back at the next start.
    #[test]
    fn a_release_drops_an_edited_back_draft_of_another_source() {
        let k = Keeper::new(scratch("release-drops-replaced"));
        let mut x = open();
        x.session.source = other_source();
        edit(&mut x, "Zz one");
        k.offer(Some(&x), shown, 0.0);
        assert!(k.flush());
        x.session.undo();
        k.offer(Some(&x), shown, 1.0);
        let mut y = open();
        edit(&mut y, "Zz applied");
        k.release(&y, "Shown".into(), &[FileKind::EntrySwaps], false);
        k.offer(Some(&y), shown, 2.0);
        assert!(k.flush());
        assert_eq!(only(&k).source, y.session.source, "only the open account's draft");
    }

    /// The kept snapshot is the session without its undo steps (each a whole model): it
    /// is cloned on every edit while unsaved. What it writes is the same.
    #[test]
    fn draft_snapshot_excludes_undo_stack() {
        let k = Keeper::new(scratch("no-undo-stack"));
        let mut w = open();
        edit(&mut w, "Zz one");
        edit(&mut w, "Zz two");
        assert!(w.session.can_undo());
        k.offer(Some(&w), shown, 0.0);
        let kept = k.state().pending.as_ref().map(|p| p.ws.session.clone()).unwrap();
        assert!(!kept.can_undo(), "no undo steps in the draft's snapshot");
        assert_eq!(kept.revision(), w.session.revision());
        assert!(w.session.can_undo(), "the open session keeps its own");
        assert!(k.flush());
        assert_eq!(only(&k).files[0].bytes, w.session.encode().unwrap()[0].1);
    }

    /// Edits undone (or edited back by hand) to the files as opened: the draft goes.
    #[test]
    fn edited_back_removes_the_draft() {
        let k = Keeper::new(scratch("edited-back"));
        let mut w = open();
        edit(&mut w, "Zz one");
        k.offer(Some(&w), shown, 0.0);
        assert!(k.flush());
        assert_eq!(k.load().len(), 1);
        w.session.undo();
        assert!(w.session.dirty().is_empty());
        k.offer(Some(&w), shown, 100.0);
        k.flush();
        assert!(k.load().is_empty(), "back as opened: no draft");
    }

    /// Edited back to the files as opened, then another account opened (nothing asked:
    /// nothing is unsaved) and edited before the next write: the first one's draft goes,
    /// never offered at the next start.
    #[test]
    fn edited_back_then_replaced_removes_the_draft() {
        let k = Keeper::new(scratch("edited-back-replaced"));
        let mut x = open();
        edit(&mut x, "Zz one");
        k.offer(Some(&x), shown, 0.0);
        assert!(k.flush());
        x.session.undo();
        k.offer(Some(&x), shown, 1.0);
        let mut y = open();
        y.session.source = other_source();
        k.offer(Some(&y), shown, 2.0);
        edit(&mut y, "Zz two");
        k.offer(Some(&y), shown, 3.0);
        assert!(k.flush());
        assert_eq!(only(&k).source, other_source(), "only the edited account's draft");
        // Closed instead of replaced: the same.
        let mut z = open();
        edit(&mut z, "Zz three");
        k.offer(Some(&z), shown, 200.0);
        assert!(k.flush());
        assert_eq!(k.load().len(), 2);
        z.session.undo();
        k.offer(Some(&z), shown, 201.0);
        k.offer(None, shown, 202.0);
        assert_eq!(only(&k).source, other_source());
    }

    #[test]
    fn at_most_every_interval_and_not_rewritten_unchanged() {
        let dir = scratch("interval");
        let k = Keeper::new(dir.clone());
        let mut w = open();
        k.offer(Some(&w), shown, 0.0);
        edit(&mut w, "Zz one");
        assert_eq!(k.offer(Some(&w), shown, 10.0), Offer::Wait(20.0));
        assert_eq!(k.offer(Some(&w), shown, 30.0), Offer::Due);
        assert!(k.flush());
        // Unchanged since: nothing new, however long.
        assert_eq!(k.offer(Some(&w), shown, 100.0), Offer::Idle);
        assert!(!k.flush(), "not written again");
        edit(&mut w, "Zz two");
        assert_eq!(k.offer(Some(&w), shown, 40.0), Offer::Wait(20.0), "30 s after the last write");
        assert_eq!(k.offer(Some(&w), shown, 60.0), Offer::Due);
    }

    /// Pause and close write at once, whatever the interval.
    #[test]
    fn flush_writes_the_latest_at_once() {
        let k = Keeper::new(scratch("flush"));
        let mut w = open();
        edit(&mut w, "Zz one");
        k.offer(Some(&w), shown, 0.0);
        edit(&mut w, "Zz two");
        k.offer(Some(&w), shown, 1.0);
        assert!(k.flush());
        assert_eq!(only(&k).files[0].bytes, w.session.encode().unwrap()[0].1);
    }

    #[test]
    fn removed_on_save_and_on_discard() {
        let k = Keeper::new(scratch("save-discard"));
        let mut w = open();
        edit(&mut w, "Zz one");
        k.offer(Some(&w), shown, 0.0);
        assert!(k.flush());
        k.saved(&w.session.source, w.session.revision());
        assert!(k.load().is_empty(), "saved: removed");
        // The pre-save session, still shown until the save's result arrives, is not
        // drafted again.
        k.offer(Some(&w), shown, 100.0);
        assert!(!k.flush());
        edit(&mut w, "Zz two");
        k.offer(Some(&w), shown, 200.0);
        assert!(k.flush());
        k.discarded(&w.session.source, w.session.revision());
        assert!(k.load().is_empty(), "discarded: removed");
    }

    /// A save of an older snapshot keeps the draft of edits made since.
    #[test]
    fn save_of_an_older_snapshot_keeps_newer_edits() {
        let k = Keeper::new(scratch("older-save"));
        let mut w = open();
        edit(&mut w, "Zz one");
        let snapshot = w.session.revision();
        edit(&mut w, "Zz two");
        k.offer(Some(&w), shown, 0.0);
        assert!(k.flush());
        k.saved(&w.session.source, snapshot);
        assert_eq!(k.load().len(), 1);
    }

    /// A draft from an earlier run stays until this run writes one: saving or discarding
    /// other edits doesn't remove it.
    #[test]
    fn an_earlier_runs_draft_stays_until_replaced() {
        let dir = scratch("earlier");
        let d = sample();
        write_atomic(&dir.join(file_name_of(&d.source)), &d.to_bytes().unwrap()).unwrap();
        let k = Keeper::new(dir);
        let mut w = open();
        edit(&mut w, "Zz one");
        k.discarded(&w.session.source, w.session.revision());
        k.saved(&w.session.source, w.session.revision());
        let stored = k.load().remove(0);
        assert_eq!(stored.draft.shown, d.shown);
        k.remove(&stored);
        assert!(k.load().is_empty(), "Discard draft deletes it");
    }

    #[test]
    fn damaged_draft_is_ignored_and_logged() {
        crate::test_log::init();
        let dir = scratch("damaged");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("0123456789abcdef.bin"), b"bankstander draft 2\ntime 2026-12-09T18:52:04\nfile entryswaps.dat - 999\nshort").unwrap();
        assert!(Keeper::new(dir).load().is_empty());
        let line = "draft ignored: it is cut short; moved aside as 0123456789abcdef.bin.damaged";
        assert!(crate::test_log::lines().iter().any(|l| l == line), "logged");
    }

    /// How many lines logged so far name `name`.
    fn logged_about(name: &str) -> usize {
        crate::test_log::lines().iter().filter(|l| l.contains(name)).count()
    }

    /// A draft that doesn't read (damaged, or an earlier format) is moved aside once as
    /// `<name>.damaged` (an older one there is replaced), with one line; the next start
    /// finds no draft and logs nothing about it. The `.damaged` file is never offered.
    #[test]
    fn an_unreadable_draft_is_moved_aside_once() {
        crate::test_log::init();
        let dir = scratch("moved-aside");
        std::fs::create_dir_all(&dir).unwrap();
        let mut v1 = sample().to_bytes().unwrap();
        v1[b"bankstander draft ".len()] = b'1';
        let files: [(&str, &[u8]); 2] = [("00000000000da001.bin", b"bankstander draft 2\nshort"), ("00000000000da002.bin", &v1)];
        // An older `.damaged` of the first, and a readable draft's bytes under a
        // `.damaged` name: neither is offered.
        std::fs::write(dir.join("00000000000da001.bin.damaged"), b"older").unwrap();
        std::fs::write(dir.join("00000000000da003.bin.damaged"), sample().to_bytes().unwrap()).unwrap();
        for (name, bytes) in files {
            std::fs::write(dir.join(name), bytes).unwrap();
        }
        assert!(Keeper::new(dir.clone()).load().is_empty());
        for (name, bytes) in files {
            assert!(!dir.join(name).exists(), "{name} moved");
            assert_eq!(std::fs::read(dir.join(format!("{name}.damaged"))).unwrap(), bytes, "{name} kept aside, the older one replaced");
            assert_eq!(logged_about(name), 1, "{name}: one line");
        }
        // The next start: nothing offered, nothing logged.
        assert!(Keeper::new(dir.clone()).load().is_empty());
        for (name, _) in files {
            assert_eq!(logged_about(name), 1, "{name}: nothing more");
        }
        assert_eq!(logged_about("00000000000da003"), 0);
    }

    /// A draft that reads but whose file is skipped at restore as read only is a draft
    /// (I2: never deleted): it stays where it is, offered at every start.
    #[test]
    fn a_draft_skipped_as_read_only_stays() {
        let dir = scratch("read-only-stays");
        let v2 = b"2\nAltar,Pray-at\n";
        let mut d = sample();
        d.files = vec![DraftFile { kind: FileKind::EntrySwaps, bytes: SWAPS.to_vec(), base: Some(hash(SWAPS)), opened: None }];
        let path = dir.join(file_name_of(&d.source));
        write_atomic(&path, &d.to_bytes().unwrap()).unwrap();
        let now = session_with(&[(FileKind::EntrySwaps, v2)]);
        for _ in 0..2 {
            let stored = only(&Keeper::new(dir.clone()));
            assert_eq!(check(&stored, &now), Found::Nothing(vec![(FileKind::EntrySwaps, Skip::ReadOnly("2".into()))]));
        }
        assert!(path.exists());
        assert!(!dir.join(format!("{}.damaged", file_name_of(&d.source))).exists());
    }

    /// After its source's damaged draft was moved aside, a new draft of that source is
    /// written and offered as usual; the `.damaged` file stays.
    #[test]
    fn a_new_draft_after_a_damaged_one_still_works() {
        let dir = scratch("new-after-damaged");
        let w = open();
        let name = file_name_of(&w.session.source);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(&name), b"damaged").unwrap();
        let k = Keeper::new(dir.clone());
        assert!(k.load().is_empty());
        let mut w = w;
        edit(&mut w, "Zz one");
        k.offer(Some(&w), shown, 0.0);
        assert!(k.flush());
        assert_eq!(only(&k).source, w.session.source);
        assert_eq!(std::fs::read(dir.join(format!("{name}.damaged"))).unwrap(), b"damaged");
    }

    /// A draft that can't be moved aside stays as it is, logged at each start as such.
    #[test]
    fn a_draft_that_cant_be_moved_aside_stays() {
        crate::test_log::init();
        let dir = scratch("not-moved-aside");
        let name = "00000000000da004.bin";
        // A folder with a file in it where it would go: the rename fails.
        std::fs::create_dir_all(dir.join(format!("{name}.damaged")).join("x")).unwrap();
        std::fs::write(dir.join(name), b"damaged").unwrap();
        assert!(Keeper::new(dir.clone()).load().is_empty());
        assert_eq!(std::fs::read(dir.join(name)).unwrap(), b"damaged", "kept as it is");
        let lines: Vec<String> = crate::test_log::lines().into_iter().filter(|l| l.contains(name)).collect();
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].contains("could not be moved aside"), "{lines:?}");
    }

    #[test]
    fn check_tells_changed_gone_and_unreadable() {
        let w = open();
        let mut d = sample();
        d.files = vec![DraftFile { kind: FileKind::EntrySwaps, bytes: SWAPS.to_vec(), base: Some(hash(SWAPS)), opened: None }];
        assert_eq!(check(&d, &w.session), Found::Ready { changed: false, apply: vec![FileKind::EntrySwaps], skip: vec![], merged: vec![], highlights: 0 });
        d.files[0].base = Some(hash(b"other"));
        assert_eq!(check(&d, &w.session), Found::Ready { changed: true, apply: vec![FileKind::EntrySwaps], skip: vec![], merged: vec![], highlights: 0 });
        assert_eq!(check(&d, &session_with(&[])), Found::Gone);
        let fs = osrs_sync::MemFs::new();
        let l = Layout::android_default();
        let a = AccountId::fixture(Place::U0);
        fs.fail_reads_under(&a.base(&l).unwrap().to_string_lossy().replace('\\', "/"));
        assert!(matches!(check(&d, &Session::load(&fs, &l, SaveTarget::Game(a))), Found::Unreadable(_)));
    }

    #[test]
    fn drafts_folder_is_beside_the_apps_cache_only() {
        assert_eq!(dir_on(Path::new("/home/u/bankstander/cache"), false), Path::new("/home/u/bankstander/drafts"));
        assert_eq!(dir_on(Path::new("/tmp/bankstander"), false), Path::new("/tmp/bankstander/drafts"));
        assert_eq!(dir_on(Path::new("/tmp/bankstander"), true), Path::new("/tmp/bankstander/drafts"));
        assert_eq!(dir_for(Path::new("/tmp/bankstander")), Path::new("/tmp/bankstander/drafts"));
    }

    /// Auto Backup leaves out `no_backup`.
    #[test]
    fn android_drafts_live_in_no_backup() {
        assert_eq!(dir_on(Path::new("/data/user/0/app/cache"), true), Path::new("/data/user/0/app/no_backup/drafts"));
        assert_eq!(dir_on(Path::new("/data/user/0/app/cache"), true).file_name().unwrap(), "drafts");
    }

    /// A second source's edits never replace or remove the first's draft.
    fn other_source() -> SaveTarget {
        SaveTarget::Folder { dir: "/w/stuff".into(), backup_dir: "/w/osrs_backups/stuff".into() }
    }

    #[test]
    fn a_new_draft_replaces_only_its_own_source() {
        let dir = scratch("per-source");
        let (a, mut b) = (sample(), sample());
        b.source = other_source();
        write_atomic(&dir.join(file_name_of(&a.source)), &a.to_bytes().unwrap()).unwrap();
        write_atomic(&dir.join(file_name_of(&b.source)), &b.to_bytes().unwrap()).unwrap();
        let name = file_name_of(&a.source);
        assert_eq!(name.len(), 16 + 4);
        assert!(name[..16].bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)));
        assert_ne!(name, file_name_of(&b.source));
        let k = Keeper::new(dir.clone());
        let mut w = open();
        edit(&mut w, "Zz one");
        k.offer(Some(&w), shown, 0.0);
        assert!(k.flush());
        let all = k.load();
        assert_eq!(all.len(), 2, "the other source's draft stays: {}", all.len());
        let mine = all.iter().find(|s| s.draft.source == w.session.source).unwrap();
        assert_eq!(mine.draft.files[0].bytes, w.session.encode().unwrap()[0].1, "replaced");
        assert!(all.iter().any(|s| s.draft.source == b.source && s.draft.files == b.files), "untouched");
    }

    #[test]
    fn save_removes_only_its_own_draft() {
        let dir = scratch("save-own");
        let mut other = sample();
        other.source = other_source();
        write_atomic(&dir.join(file_name_of(&other.source)), &other.to_bytes().unwrap()).unwrap();
        let k = Keeper::new(dir);
        let mut w = open();
        edit(&mut w, "Zz one");
        k.offer(Some(&w), shown, 0.0);
        assert!(k.flush());
        assert_eq!(k.load().len(), 2);
        k.saved(&w.session.source, w.session.revision());
        let left = k.load();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].draft.source, other.source, "the other source's draft is kept");
        // An earlier run's draft of that source is not this run's to remove.
        k.discarded(&other.source, w.session.revision());
        assert_eq!(k.load().len(), 1);
    }

    /// A write that fails for I/O is tried again by the next flush, with no temporary
    /// file left behind.
    #[test]
    fn failed_draft_write_is_retried_on_next_flush() {
        let dir = scratch("retry");
        let k = Keeper::new(dir.clone());
        let mut w = open();
        edit(&mut w, "Zz one");
        k.offer(Some(&w), shown, 0.0);
        // A folder where the file goes: the rename fails after the temporary is written.
        let file = dir.join(file_name_of(&w.session.source));
        std::fs::create_dir_all(&file).unwrap();
        assert!(!k.flush(), "the write fails");
        let names: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(names, [file.file_name().unwrap()], "no temporary file is left");
        assert_eq!(k.offer(Some(&w), shown, 100.0), Offer::Due, "still due");
        std::fs::remove_dir(&file).unwrap();
        assert!(k.flush(), "the same revision is written by the next flush");
        assert_eq!(only(&k).source, w.session.source);
    }

    /// The first failed write of a run of failures is told once, with why; the next
    /// success once, so the app can take its toast down.
    #[test]
    fn a_run_of_failed_writes_is_told_once_and_its_end_once() {
        let dir = scratch("failure-told");
        let k = Keeper::new(dir.clone());
        let mut w = open();
        edit(&mut w, "Zz one");
        k.offer(Some(&w), shown, 0.0);
        let file = dir.join(file_name_of(&w.session.source));
        std::fs::create_dir_all(&file).unwrap();
        assert_eq!(k.take_failure(), None, "nothing written yet");
        assert!(!k.flush());
        assert!(matches!(k.take_failure(), Some(Some(why)) if !why.is_empty()), "the failure is told");
        assert_eq!(k.take_failure(), None, "once");
        assert!(!k.flush());
        assert_eq!(k.take_failure(), None, "not again while it keeps failing");
        std::fs::remove_dir(&file).unwrap();
        assert!(k.flush());
        assert_eq!(k.take_failure(), Some(None), "the next success is told");
        assert_eq!(k.take_failure(), None, "once");
        edit(&mut w, "Zz two");
        k.offer(Some(&w), shown, 100.0);
        assert!(k.flush());
        assert_eq!(k.take_failure(), None, "a success after a success says nothing");
    }

    /// Opened-from bytes that don't match the draft's hash are damaged: not merged against,
    /// the file goes back whole (the dialog's note), and it is logged by file name only.
    #[test]
    fn opened_bytes_not_matching_their_hash_restore_whole() {
        crate::test_log::init();
        let w = open();
        let mut d = sample();
        let opened = b"1\nNot,What\n".to_vec();
        d.files = vec![DraftFile { kind: FileKind::EntrySwaps, bytes: SWAPS.to_vec(), base: Some(hash(b"other")), opened: Some(opened) }];
        assert_eq!(check(&d, &w.session), Found::Ready { changed: true, apply: vec![FileKind::EntrySwaps], skip: vec![], merged: vec![], highlights: 0 });
        let line = "draft: entryswaps.dat's opened-from bytes don't match its hash; restored whole";
        assert!(crate::test_log::lines().iter().any(|l| l == line), "logged");
    }

    /// Restore applies a drafted file only where it was read and understood now, or
    /// missing then and now; locked, gone and damaged ones are named and left out.
    #[test]
    fn check_applies_only_editable_files() {
        let base = Some(hash(SWAPS));
        let file = |kind, bytes: &[u8], base| DraftFile { kind, bytes: bytes.to_vec(), base, opened: None };
        let mut d = sample();
        d.files = vec![file(FileKind::EntrySwaps, SWAPS, base), file(FileKind::EntrySwapsAlt, SWAPS_ALT, None), file(FileKind::Preferences2, PREFS, Some(1))];
        // entryswapsalt.dat missing then and now; preferences2.dat there then, gone now.
        let now = session_with(&[(FileKind::EntrySwaps, SWAPS)]);
        assert_eq!(
            check(&d, &now),
            Found::Ready { changed: false, apply: vec![FileKind::EntrySwaps, FileKind::EntrySwapsAlt], skip: vec![(FileKind::Preferences2, Skip::Gone)], merged: vec![], highlights: 0 }
        );
        // A file not understood now, and a damaged draft of another.
        let mut now = session_with(&[(FileKind::EntrySwaps, SWAPS), (FileKind::Preferences2, PREFS)]);
        now.set_prefs_for_test(crate::session::Parsed::Locked("unknown file version".into()));
        d.files = vec![file(FileKind::EntrySwaps, b"\xff\xfe not swaps", base), file(FileKind::Preferences2, PREFS, Some(hash(PREFS)))];
        let skip = vec![(FileKind::EntrySwaps, Skip::Damaged), (FileKind::Preferences2, Skip::Locked("unknown file version".into()))];
        assert_eq!(check(&d, &now), Found::Nothing(skip));
    }

    /// A draft goes only into the version it was made in, and never into a read-only
    /// file: each is named, with the versions.
    #[test]
    fn check_names_another_version_and_a_read_only_file() {
        let file = |kind, bytes: &[u8]| DraftFile { kind, bytes: bytes.to_vec(), base: Some(hash(bytes)), opened: None };
        let v2 = b"2\nAltar,Pray-at\n";
        let mut d = sample();
        d.files = vec![file(FileKind::EntrySwaps, SWAPS), file(FileKind::EntrySwapsAlt, v2)];
        // entryswaps.dat is version 2 now (read only); entryswapsalt.dat is version 1.
        let now = session_with(&[(FileKind::EntrySwaps, v2), (FileKind::EntrySwapsAlt, SWAPS_ALT)]);
        let skip = vec![
            (FileKind::EntrySwaps, Skip::ReadOnly("2".into())),
            (FileKind::EntrySwapsAlt, Skip::Version { draft: "2".into(), now: "1".into() }),
        ];
        assert_eq!(check(&d, &now), Found::Nothing(skip.clone()));
        assert_eq!(skip[0].1.line(FileKind::EntrySwaps), "entryswaps.dat is not restored: it is read only (version 2).");
        assert_eq!(skip[1].1.line(FileKind::EntrySwapsAlt), "entryswapsalt.dat is not restored: the draft is version 2; the file is version 1 now.");
    }
}
