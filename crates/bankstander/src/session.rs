//! An open set of game files: what was read, what parsed, and what changed.
//!
//! Only files that parsed (`Parsed::Ok`) can be edited or saved. A file the formats
//! crate doesn't understand is `Locked` and left exactly as it is; a copy to other
//! accounts still moves it, since it copies bytes. A file in a version the formats crate
//! doesn't know that reads cleanly with the known layout is parsed, but read only until
//! that version is accepted (see `versions`).
//!
//! The `Highlights/` folder beside the files is held as read, with the user's edits as
//! lines added and removed over it (see `HlEdits`): the view is the read with the edits
//! applied, and a new reading of the folder rebases the edits on it.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use chrono::{DateTime, Utc};
use osrs_formats::{FormatError, Highlights, LineEdit, Prefs, SwapFile};
use osrs_sync::{same_version, save_profile, version_of, FileKind, FileSet, Fs, Kind, Layout, Refused, RelName, Report, SaveTarget, Unusable, Versions};

use crate::drafts::HlOp;
use crate::swaps_state::sort_lines;

/// What kind of edit can't be written, without quoting it (the text may be private):
/// for the log.
pub fn error_kind(e: &FormatError) -> &'static str {
    match e {
        FormatError::Unencodable { .. } => "text that can't be written as Windows-1252",
        FormatError::Malformed { .. } => "a name or option with a comma or line break",
        _ => "a file that can't be written",
    }
}

/// The part of the editor `kind`'s edits come from, for a message.
fn where_label(kind: FileKind) -> &'static str {
    match kind {
        FileKind::EntrySwaps => Area::Swaps.label(),
        FileKind::EntrySwapsAlt => Area::ShiftSwaps.label(),
        FileKind::Preferences2 => "Bank tags or Ground items",
    }
}

/// Why `kind`'s edits can't be saved, naming the text and where it is, for the person
/// who typed it (on screen only; the log uses [`error_kind`]). `ground_item` says the text
/// is a hidden or highlighted ground item rather than a bank tag, for the preferences file.
fn error_text(kind: FileKind, e: &FormatError, ground_item: Option<crate::ground_state::List>) -> String {
    let place = match (kind, ground_item) {
        (FileKind::EntrySwaps, _) => "swap",
        (FileKind::EntrySwapsAlt, _) => "shift-click swap",
        (FileKind::Preferences2, Some(crate::ground_state::List::Hidden)) => "hidden ground item",
        (FileKind::Preferences2, Some(crate::ground_state::List::Highlighted)) => "highlighted ground item",
        (FileKind::Preferences2, None) => "bank tag",
    };
    match e {
        FormatError::Unencodable { text } => match osrs_formats::first_unencodable(text) {
            Some(c) => format!("Can't save: the {place} \"{text}\" has a character the game can't store ({c})"),
            None => format!("Can't save: {text}"),
        },
        FormatError::Malformed { what, .. } => format!("Can't save: {what} (in {})", where_label(kind)),
        _ => format!("Can't save: {}", error_kind(e)),
    }
}

/// A part of the editor where edits are made, for counting them.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Area {
    Swaps,
    ShiftSwaps,
    BankTags,
    GroundItems,
    /// NPC tag-alls, in the Highlights folder's `groups_hl.json`.
    NpcHighlights,
    /// Tile markers, in the Highlights folder's region files.
    TileMarkers,
}

impl Area {
    pub const ALL: [Area; 6] = [Area::Swaps, Area::ShiftSwaps, Area::BankTags, Area::GroundItems, Area::NpcHighlights, Area::TileMarkers];

    pub fn label(self) -> &'static str {
        match self {
            Area::Swaps => "Swaps",
            Area::ShiftSwaps => "Shift-click swaps",
            Area::BankTags => "Bank tags",
            Area::GroundItems => "Ground items",
            Area::NpcHighlights => "NPC highlights",
            Area::TileMarkers => "Tile markers",
        }
    }

    /// The kind this area's edits land in: a game file, or the Highlights folder.
    pub fn kind(self) -> Kind {
        match self {
            Area::Swaps => Kind::File(FileKind::EntrySwaps),
            Area::ShiftSwaps => Kind::File(FileKind::EntrySwapsAlt),
            Area::BankTags | Area::GroundItems => Kind::File(FileKind::Preferences2),
            Area::NpcHighlights | Area::TileMarkers => Kind::Highlights,
        }
    }

    /// Whether this area's edits land in game file `k`.
    fn in_file(self, k: FileKind) -> bool {
        self.kind() == Kind::File(k)
    }

    /// The area an edit to `kind` is counted in when its source isn't known (a draft).
    fn of_file(kind: FileKind) -> Area {
        match kind {
            FileKind::EntrySwaps => Area::Swaps,
            FileKind::EntrySwapsAlt => Area::ShiftSwaps,
            FileKind::Preferences2 => Area::BankTags,
        }
    }
}

/// A file the editor may change (`Ok`), one it must leave alone (`Locked`, with the
/// reason), or one that isn't there.
#[derive(Debug, Clone, PartialEq)]
pub enum Parsed<T> {
    Ok(T),
    Locked(String),
    Missing,
}

impl<T> Parsed<T> {
    pub fn ok(&self) -> Option<&T> {
        match self {
            Parsed::Ok(v) => Some(v),
            _ => None,
        }
    }
    #[cfg(test)]
    fn ok_mut(&mut self) -> Option<&mut T> {
        match self {
            Parsed::Ok(v) => Some(v),
            _ => None,
        }
    }
    pub fn locked(&self) -> Option<&str> {
        match self {
            Parsed::Locked(r) => Some(r),
            _ => None,
        }
    }
}

/// The most undo steps a session keeps; the oldest goes first.
pub const UNDO_STEPS: usize = 50;

/// A remove or reorder just made, for an Undo toast: `Removed "Bucket"`.
#[derive(Debug, Clone, PartialEq)]
pub struct Snack {
    pub text: String,
}

/// One file's parsed model, or the Highlights edits, as kept by an undo step.
#[derive(Debug, Clone)]
enum Model {
    Swaps(Parsed<SwapFile>),
    SwapsAlt(Parsed<SwapFile>),
    Prefs(Parsed<Prefs>),
    Highlights(HlEdits),
}

impl Model {
    fn kind(&self) -> Kind {
        match self {
            Model::Swaps(_) => Kind::File(FileKind::EntrySwaps),
            Model::SwapsAlt(_) => Kind::File(FileKind::EntrySwapsAlt),
            Model::Prefs(_) => Kind::File(FileKind::Preferences2),
            Model::Highlights(_) => Kind::Highlights,
        }
    }
}

/// Whether Highlights edits `a` and `b` are of one entry: the same file and line, or the
/// same tag (name and padded options) or tile (floor and position) in that file.
pub fn hl_same_entry(a: &LineEdit, b: &LineEdit) -> bool {
    a.file == b.file && (a.line == b.line || hl_entry(a).is_some_and(|e| hl_entry(b).as_ref() == Some(&e)))
}

/// What [`Session::apply_highlight_ops`] did with a draft's Highlights edits.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HlApplied {
    /// The edits that went in: those the folder doesn't hold already.
    pub applied: usize,
    /// The edits left out (their file can't be edited now), and from how many files.
    pub skipped: usize,
    pub skipped_files: usize,
}

/// The Highlights edits: lines added to and removed from the folder's files, made over
/// the files as read (the base). Kept netted, so each line has only its last change:
/// adding a line a pending remove takes out (or another line of the same entry: the same
/// tag, the same tile) cancels that remove, and removing a pending add cancels the add.
/// Edited back, it is empty.
#[derive(Debug, Clone, Default, PartialEq)]
struct HlEdits {
    add: BTreeSet<LineEdit>,
    remove: BTreeSet<LineEdit>,
    /// Of the lines added, those of a marker moved: where it was (a line removed).
    moved: BTreeMap<LineEdit, LineEdit>,
}

/// What makes two Highlights lines one entry (see [`hl_entry`]).
#[derive(Debug, PartialEq)]
enum HlEntry {
    Tag(String, Vec<String>),
    Tile(u8, i32, i32),
}

/// The entry line `e` is, as the view reads it: a tag (its name and padded options) or a
/// tile (its floor and position); `None` for a line of no known shape.
fn hl_entry(e: &LineEdit) -> Option<HlEntry> {
    let data = serde_json::to_vec(&serde_json::json!({ "6": [e.line] })).ok()?;
    let h = Highlights::from_files([(e.file.as_str(), data.as_slice())]);
    match (h.tags.first(), h.markers.first()) {
        (Some(t), _) => Some(HlEntry::Tag(t.name.clone(), t.options.clone())),
        (_, Some(m)) => Some(HlEntry::Tile(m.plane, m.x, m.y)),
        _ => None,
    }
}

impl HlEdits {
    fn is_empty(&self) -> bool {
        self.add.is_empty() && self.remove.is_empty()
    }

    /// Adds `e`, a marker moved from `from` when given. A pending remove of the same line
    /// is cancelled instead; failing that, one of another line of the same entry in that
    /// file.
    fn add(&mut self, e: LineEdit, from: Option<LineEdit>) {
        let entry = hl_entry(&e);
        let same_entry = || self.remove.iter().find(|r| r.file == e.file && entry.is_some() && hl_entry(r) == entry);
        let undone = self.remove.get(&e).or_else(same_entry).cloned();
        if let Some(r) = undone {
            self.remove.remove(&r);
            self.moved.retain(|_, o| *o != r);
            return;
        }
        if let Some(from) = from.filter(|f| self.remove.contains(f)) {
            self.moved.insert(e.clone(), from);
        }
        self.add.insert(e);
    }

    /// Removes `e`: a pending add of it is cancelled instead, and where that marker was
    /// moved from (if it was) returned.
    fn remove(&mut self, e: LineEdit) -> Option<LineEdit> {
        if self.add.remove(&e) {
            return self.moved.remove(&e);
        }
        self.remove.insert(e);
        None
    }

    /// The files these edits touch, by their own names.
    fn files(&self) -> BTreeSet<&str> {
        self.add.iter().chain(&self.remove).map(|e| e.file.as_str()).collect()
    }

    /// `files` with every file a move links to one of them (a marker moved from one
    /// region's file to another's: one edit in two files), and so on: what is saved, or
    /// left unsaved, together.
    fn with_moves_across(&self, files: &BTreeSet<String>) -> BTreeSet<String> {
        let mut all = files.clone();
        loop {
            let more: Vec<String> = self
                .moved
                .iter()
                .filter_map(|(a, r)| match (all.contains(&a.file), all.contains(&r.file)) {
                    (true, false) => Some(r.file.clone()),
                    (false, true) => Some(a.file.clone()),
                    _ => None,
                })
                .collect();
            if more.is_empty() {
                return all;
            }
            all.extend(more);
        }
    }

    /// Only the edits of `file`.
    fn of_file(&self, file: &str) -> HlEdits {
        let only = |set: &BTreeSet<LineEdit>| set.iter().filter(|e| e.file == file).cloned().collect();
        HlEdits { add: only(&self.add), remove: only(&self.remove), moved: self.moved.iter().filter(|(a, _)| a.file == file).map(|(a, r)| (a.clone(), r.clone())).collect() }
    }
}

/// The name a Highlights file has in the folder, without the folder (`Highlights/x` is
/// `x`): how the model knows it.
fn bare(n: &RelName) -> &str {
    n.as_str().split_once('/').map_or(n.as_str(), |(_, f)| f)
}

/// The Highlights file `file` (its own name) as the carrying code names it.
fn hl_rel(file: &str) -> Option<RelName> {
    let osrs_sync::Shape::Folder { dir, .. } = Kind::Highlights.shape() else { return None };
    RelName::new(&format!("{dir}/{file}"))
}

/// `edits` applied to `base` (see `osrs_formats::apply_edits`): the files that change.
fn hl_apply(base: &FileSet, edits: &HlEdits) -> Result<BTreeMap<String, Vec<u8>>, osrs_formats::EditRefused> {
    osrs_formats::apply_edits(base.iter().map(|(n, d)| (bare(n), d.as_slice())), &edits.add, &edits.remove)
}

/// The lines the view reads in `file` as `data` holds it (none when it is missing): its
/// tags, or its tile markers.
fn hl_lines(file: &str, data: Option<&[u8]>) -> BTreeSet<String> {
    let Some(data) = data else { return BTreeSet::new() };
    let h = Highlights::from_files([(file, data)]);
    h.tags.into_iter().map(|t| t.line).chain(h.markers.into_iter().map(|m| m.line)).collect()
}

/// `edits`, made over `old`, made over `new` instead: each file of `files` or edited
/// gets the lines that make it read as `old` with `edits` shows it (lines it lacks
/// added, lines it has that the edited file lacks removed), whatever `new` holds of it.
/// So after a save wrote some files (`new`: the files as written), what the user sees
/// stays, and what is unsaved is exactly what the files written don't hold yet: an edit
/// made after the save's snapshot stays, even one taking back what the save wrote (the
/// netted edits alone can't say that). A file whose edits don't apply to `old`, or that
/// `old` lacks and wasn't written, keeps them as they are. A move stays paired while both
/// its lines are still edits.
fn hl_retarget(old: &FileSet, edits: &HlEdits, new: &FileSet, files: &BTreeSet<String>) -> HlEdits {
    let mut out = HlEdits::default();
    let touched: BTreeSet<String> = files.iter().cloned().chain(edits.files().into_iter().map(str::to_string)).collect();
    for f in touched {
        let own = edits.of_file(&f);
        let Some(rel) = hl_rel(&f) else { continue };
        if !files.contains(&f) && !old.contains_key(&rel) {
            // Not written, and missing from `old` (caught as the game made it anew): its
            // edits stay as they are; `old` can't say what it should hold.
            out.add.extend(own.add);
            out.remove.extend(own.remove);
            out.moved.extend(own.moved);
            continue;
        }
        let want = match hl_apply(old, &own) {
            Ok(mut changed) => changed.remove(&f).or_else(|| old.get(&rel).cloned()),
            Err(_) => {
                out.add.extend(own.add);
                out.remove.extend(own.remove);
                out.moved.extend(own.moved);
                continue;
            }
        };
        let (want, now) = (hl_lines(&f, want.as_deref()), hl_lines(&f, new.get(&rel).map(Vec::as_slice)));
        let at = |line: &String| LineEdit { file: f.clone(), line: line.clone() };
        out.add.extend(want.difference(&now).map(at));
        out.remove.extend(now.difference(&want).map(at));
    }
    out.moved = edits.moved.iter().filter(|(a, o)| out.add.contains(*a) && out.remove.contains(*o)).map(|(a, o)| (a.clone(), o.clone())).collect();
    out
}

/// The Highlights as the session shows them, worked out once per change of its base or
/// edits.
#[derive(Debug, Clone)]
struct HlView {
    /// The base with the edits applied, read.
    read: Arc<HighlightsRead>,
    /// The files the edits change, by their own names, with their new bytes.
    changed: BTreeMap<String, Vec<u8>>,
}

/// Where a marker is, as the change sheet names it: "2934, 3282 · Ground".
fn marker_words(m: &osrs_formats::TileMarker) -> String {
    format!("{}, {} \u{b7} {}", m.x, m.y, osrs_formats::floor_name(m.plane))
}

/// A tag as the change sheet names it: "Banker · Talk-to · Bank", or the name alone when
/// it has no options; the name without the game's markup, as the list shows it.
fn tag_words(t: &osrs_formats::TagAll) -> String {
    let name = osrs_formats::strip_markup(&t.name);
    if t.options.iter().all(String::is_empty) {
        name
    } else {
        format!("{name} \u{b7} {}", osrs_formats::options_line(&t.options))
    }
}

/// A model as an undo step keeps it; made only in this module (see [`Editable`]).
pub struct Kept(Model);

/// A file's parsed model that [`Session::commit`] edits: [`SwapFile`] (entryswaps and
/// entryswapsalt) or [`Prefs`] (preferences2). Its two functions take or make what only
/// a `Session` holds, so outside this module they are of no use: the one way to change a
/// model is `commit`.
pub trait Editable: Clone + PartialEq + Sized {
    /// `kind`'s model of these, if `kind` is a file of this type.
    fn pick<'a>(swaps: &'a mut Parsed<SwapFile>, swaps_alt: &'a mut Parsed<SwapFile>, prefs: &'a mut Parsed<Prefs>, kind: FileKind) -> Option<&'a mut Parsed<Self>>;
    /// `kind`'s model `p`, as an undo step keeps it.
    fn kept(p: Parsed<Self>, kind: FileKind) -> Kept;
}

impl Editable for SwapFile {
    fn pick<'a>(swaps: &'a mut Parsed<SwapFile>, swaps_alt: &'a mut Parsed<SwapFile>, _: &'a mut Parsed<Prefs>, kind: FileKind) -> Option<&'a mut Parsed<Self>> {
        match kind {
            FileKind::EntrySwaps => Some(swaps),
            FileKind::EntrySwapsAlt => Some(swaps_alt),
            FileKind::Preferences2 => None,
        }
    }

    fn kept(p: Parsed<Self>, kind: FileKind) -> Kept {
        Kept(if kind == FileKind::EntrySwapsAlt { Model::SwapsAlt(p) } else { Model::Swaps(p) })
    }
}

impl Editable for Prefs {
    fn pick<'a>(_: &'a mut Parsed<SwapFile>, _: &'a mut Parsed<SwapFile>, prefs: &'a mut Parsed<Prefs>, kind: FileKind) -> Option<&'a mut Parsed<Self>> {
        (kind == FileKind::Preferences2).then_some(prefs)
    }

    fn kept(p: Parsed<Self>, _: FileKind) -> Kept {
        Kept(Model::Prefs(p))
    }
}

/// What undo (or redo) puts back: one file's model (or the Highlights edits) and the edit
/// counts of that moment.
#[derive(Debug, Clone)]
struct Step {
    model: Model,
    counts: HashMap<Area, usize>,
}

/// What is unsaved, worked out once per revision.
#[derive(Debug, Clone, Default)]
struct Dirty {
    /// See [`Session::dirty`].
    kinds: Vec<Kind>,
    /// See [`Session::areas_unsaved`].
    areas: Vec<Area>,
}

#[derive(Debug, Clone)]
pub struct Session {
    pub source: SaveTarget,
    swaps: Parsed<SwapFile>,
    swaps_alt: Parsed<SwapFile>,
    prefs: Parsed<Prefs>,
    /// The bytes of every file that was read (or, after a save, written).
    original: HashMap<FileKind, Vec<u8>>,
    /// What each parsed file encodes to as loaded. The model normalises CRLF, blank
    /// lines and a missing final newline, so this (not `original`) is what "unchanged"
    /// means: an unedited file is never dirty and never written.
    baseline: HashMap<FileKind, Vec<u8>>,
    /// [`Session::dirty`] as of this revision; emptied whenever the revision, a
    /// baseline or the counts change.
    dirty: OnceLock<Dirty>,
    /// See [`Session::revision`].
    revision: u64,
    /// Files whose read failed (not "missing": su refused, say).
    unread: HashSet<FileKind>,
    /// Edits made since load, by area; see `note_edit`.
    counts: HashMap<Area, usize>,
    /// Undo steps, oldest first (at most [`UNDO_STEPS`]), and the steps undone, latest
    /// last. Both only ever hold states of this reading of the files: a load, save,
    /// discard or reload empties them.
    undo: VecDeque<Step>,
    redo: Vec<Step>,
    /// The latest remove or reorder, until taken.
    snack: Option<Snack>,
    /// The versions the user said to edit anyway: a file in another version the formats
    /// crate doesn't know is read only (see [`Session::read_only`]).
    versions: Versions,
    /// The revision whose undo history this session may take over (see
    /// [`Session::keep_history_from`]): its own, or for a snapshot the session's it was
    /// taken of.
    history_of: u64,
    /// A read-only file an edit was tried on (see [`Session::tried_read_only`]), until taken.
    tried: Option<FileKind>,
    /// The `Highlights/` folder beside the files, as read (the base of its edits): its
    /// files, and what they read as (or why the folder couldn't be read).
    hl_base: FileSet,
    hl_read: Arc<HighlightsRead>,
    /// The Highlights edits made over the base (see [`HlEdits`]).
    hl_edits: HlEdits,
    /// The base with the edits, as of the base and edits now; emptied when either changes.
    hl_view: OnceLock<HlView>,
    /// Which reading of the Highlights the edits and their undo steps belong to: new on
    /// load and when the folder is read anew dropping them (`reload_highlights`), the same
    /// across a rebase (see `keep_history_from`).
    hl_reading: u64,
    /// The Highlights files whose base a rebase kept as it was, because the edits no
    /// longer apply to the game's version (see [`Session::rebase_highlights`]): while
    /// edits of one remain, its edited bytes are never saved (they would put the old
    /// base back over the game's).
    hl_kept: BTreeSet<String>,
    /// Why the Highlights couldn't be read the last time they were read again, while
    /// there were edits: the base and edits stay as they were (nothing is kept on its
    /// account), and a save writes none of them until they read again.
    hl_unreadable: Option<String>,
}

/// A three-way merge of a file's edits with the file on disk now (see
/// [`Session::merge_with_disk`]): what both sides changed differently, named for the user
/// (`bank tag "farming"`, `the swap for "Coins"`). With none it is clean.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Merge {
    pub clashes: Vec<String>,
}

impl Merge {
    pub fn clean(&self) -> bool {
        self.clashes.is_empty()
    }
}

/// An open session and the layout its save uses (where `current/` and the backups are).
#[derive(Debug, Clone)]
pub struct Workspace {
    pub session: Session,
    pub layout: Layout,
    /// A folder session's newest game file time, when it was read: when the copy was
    /// last written ("Copy 17 Dec 12:58"). `None` for the game's own files, and when no
    /// time is known.
    pub copy_at: Option<DateTime<Utc>>,
}

/// The game's `Highlights/` folder of an open source, as read.
#[derive(Debug, Clone, PartialEq)]
pub enum HighlightsRead {
    /// What it holds; none when there is no such folder (an older game) or nothing in it.
    Read(Highlights),
    /// Why it couldn't be read (its folder couldn't be listed, a file of it read): never
    /// taken for none.
    Unreadable(String),
}

impl Workspace {
    /// `session` as the tests' open sessions hold it.
    #[cfg(test)]
    pub fn new(session: Session, layout: Layout, copy_at: Option<DateTime<Utc>>) -> Workspace {
        Workspace { session, layout, copy_at }
    }

    /// Reads `source` (see [`Session::load`], its Highlights included); a folder's file
    /// times too, in one batch. An unreadable Highlights never stops its files loading.
    pub fn load(fs: &dyn Fs, layout: Layout, source: SaveTarget) -> Workspace {
        let paths = game_paths(&layout, &source);
        let copy_at = match &source {
            SaveTarget::Game(_) => None,
            SaveTarget::Folder { .. } => fs.stat_many(&paths).into_iter().filter_map(|i| i.ok()??.modified).max().map(DateTime::<Utc>::from),
        };
        Workspace { session: Session::load(fs, &layout, source), layout, copy_at }
    }

    /// The same session without its undo steps ([`Session::snapshot`]), for a job.
    pub fn snapshot(&self) -> Workspace {
        Workspace { session: self.session.snapshot(), layout: self.layout.clone(), copy_at: self.copy_at }
    }

    /// Reads its Highlights again ([`read_highlights`]) for a disk check, its three files
    /// in the same batch: the check's reads of them that follow come from the job's memory
    /// (`CachedFs`).
    pub fn read_highlights(&self, fs: &dyn Fs) -> (HighlightsRead, FileSet) {
        let paths = game_paths(&self.layout, &self.session.source);
        read_highlights_with(fs, &self.layout, &self.session.source, &paths)
    }
}

/// The `Highlights/` folder beside `source`'s files, read: its files listed, then all read
/// in one batch (on the phone, a root command each; none read without a file), and what
/// they read as. No folder is none, as is a source this device has no folder for; a file
/// listed but gone by its read is none of it (the read is of a moment: the game makes its
/// files anew as it runs); a folder that can't be listed, or a file of it that can't be
/// read, is [`HighlightsRead::Unreadable`] (with no files), never none.
pub fn read_highlights(fs: &dyn Fs, l: &Layout, source: &SaveTarget) -> (HighlightsRead, FileSet) {
    read_highlights_with(fs, l, source, &[])
}

/// [`read_highlights`], with `also` read in the same batch and dropped (to be read from a
/// job's memory next).
fn read_highlights_with(fs: &dyn Fs, l: &Layout, source: &SaveTarget, also: &[PathBuf]) -> (HighlightsRead, FileSet) {
    let Some(base) = source_dir(l, source) else { return (HighlightsRead::Read(Highlights::default()), FileSet::new()) };
    let shape = Kind::Highlights.shape();
    let set = match osrs_sync::read_set_with(fs, &shape, &base, also, true) {
        Ok((set, _)) => set,
        Err(e) => {
            let at = match shape {
                osrs_sync::Shape::Folder { dir, .. } => base.join(dir),
                osrs_sync::Shape::One(_) => base,
            };
            log::warn!("{}", osrs_sync::log_safe(&format!("Highlights not read: could not read {}: {e}", at.display())));
            return (HighlightsRead::Unreadable(unreadable_why(&e)), FileSet::new());
        }
    };
    (read_of(&set), set)
}

/// Why the Highlights couldn't be read (`e`), as the screen says it after "Highlights
/// can't be read: ": a file by its name alone, never the folder's path nor the account
/// (the log has those, and the error's words).
fn unreadable_why(e: &std::io::Error) -> String {
    let Some(f) = e.get_ref().and_then(|i| i.downcast_ref::<osrs_sync::SetFileError>()) else {
        return "its folder can't be listed. The log has the details.".into();
    };
    let name = f.name.as_str().rsplit('/').next().unwrap_or_default();
    if osrs_sync::is_torn(&f.error) {
        format!("{name} changed while it was being read. The game may be writing it.")
    } else if f.error.kind() == std::io::ErrorKind::FileTooLarge {
        // Root reads refuse a file over 16 MiB unread: no game file is near that size.
        format!("{name} is too large to read (over 16 MiB). Move it out of the folder.")
    } else {
        format!("reading {name} failed. The log has the details.")
    }
}

/// What the Highlights files `set` read as. The model knows the files by their own
/// names, without the folder.
fn read_of(set: &FileSet) -> HighlightsRead {
    HighlightsRead::Read(Highlights::from_files(set.iter().map(|(n, d)| (bare(n), d.as_slice()))))
}

/// A new revision, never given out before in this run.
fn next_revision() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Where `kind` lives for `source`; `None` when the layout has no such folder
/// (a PC game target on a machine without the PC client).
pub fn file_path(l: &Layout, source: &SaveTarget, kind: FileKind) -> Option<PathBuf> {
    Some(source_dir(l, source)?.join(kind.file_name()))
}

/// The folder `source`'s files are in (see [`file_path`]).
fn source_dir(l: &Layout, source: &SaveTarget) -> Option<PathBuf> {
    match source {
        SaveTarget::Game(a) => a.base(l),
        SaveTarget::Folder { dir, .. } => Some(dir.clone()),
    }
}

/// Where `source`'s three files are (none when it has no folder here).
fn game_paths(l: &Layout, source: &SaveTarget) -> Vec<PathBuf> {
    FileKind::ALL.into_iter().filter_map(|k| file_path(l, source, k)).collect()
}

/// Reads one file: `None` if it is missing, `Err` with a reason if it can't be read.
fn read(fs: &dyn Fs, l: &Layout, source: &SaveTarget, kind: FileKind) -> Result<Option<Vec<u8>>, String> {
    let Some(path) = file_path(l, source, kind) else { return Ok(None) };
    match fs.read(&path) {
        Ok(b) => Ok(Some(b)),
        // Root reads too say NotFound only for a file that isn't there; any other failure
        // (su refused, say) is not "missing", so a save can't write over the real file.
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("could not read {}: {e}", path.display())),
    }
}

fn parse<T>(read: &Result<Option<Vec<u8>>, String>, f: fn(&[u8]) -> Result<T, FormatError>) -> Parsed<T> {
    match read {
        Err(e) => Parsed::Locked(e.clone()),
        Ok(None) => Parsed::Missing,
        Ok(Some(b)) => match f(b) {
            Ok(v) => Parsed::Ok(v),
            Err(e) => Parsed::Locked(e.to_string()),
        },
    }
}

/// A swap file as read (see `parse`). One that doesn't parse because it is empty or its
/// first line is no version number is locked with the reason the sync gives
/// (`osrs_sync::looks_damaged_at_rest`), not as an unknown version "".
fn parse_swaps(read: &Result<Option<Vec<u8>>, String>, kind: FileKind) -> Parsed<SwapFile> {
    match (parse(read, parse_sorted), read) {
        (Parsed::Locked(e), Ok(Some(b))) => Parsed::Locked(osrs_sync::looks_damaged_at_rest(kind, b).unwrap_or(e)),
        (p, _) => p,
    }
}

/// A swap file as the editor shows it: lines A-Z (spec addendum 4). This order is the
/// baseline, so loading an unsorted file doesn't mark it changed.
fn parse_sorted(b: &[u8]) -> Result<SwapFile, FormatError> {
    let mut f = SwapFile::parse_any_version(b)?;
    sort_lines(&mut f);
    Ok(f)
}

/// A swap file's bytes as saved: lines A-Z.
fn encode_sorted(f: &SwapFile) -> Result<Vec<u8>, FormatError> {
    let mut f = f.clone();
    sort_lines(&mut f);
    f.to_bytes()
}

/// The areas in which `mine` differs from `theirs`: ground items (hidden or highlighted),
/// bank tags (any other difference), or both. Bank tags if they don't differ at all.
fn prefs_areas(mine: &Prefs, theirs: &Prefs) -> Vec<Area> {
    use osrs_formats::{HIDDEN_GROUND_ITEMS, HIGHLIGHTED_GROUND_ITEMS};
    let without_ground = |p: &Prefs| {
        let mut p = p.clone();
        p.tail.retain(|t| t.kind != HIDDEN_GROUND_ITEMS && t.kind != HIGHLIGHTED_GROUND_ITEMS);
        p
    };
    let ground = mine.hidden_ground_items() != theirs.hidden_ground_items() || mine.highlighted_ground_items() != theirs.highlighted_ground_items();
    let bank = without_ground(mine) != without_ground(theirs);
    match (bank, ground) {
        (false, true) => vec![Area::GroundItems],
        (true, true) => vec![Area::BankTags, Area::GroundItems],
        _ => vec![Area::BankTags],
    }
}

/// The ground item names `mine` differs in from `theirs`, either list: a name moved from
/// one list to the other (in any case) once, with where it went ("Gold ring to
/// Highlighted"; no arrow: the UI fonts have none); "order changed" when only the order
/// differs. Not sorted.
fn ground_names_changed(mine: &Prefs, theirs: &Prefs) -> Vec<String> {
    use crate::ground_state::{hidden_as, List};
    let mut names = Vec::new();
    let mut moved = Vec::new();
    for list in [List::Hidden, List::Highlighted] {
        for n in list.names(mine) {
            if hidden_as(list.names(theirs), n).is_none() && hidden_as(list.other().names(theirs), n).is_some() {
                moved.push(n.to_lowercase());
                names.push(format!("{n} to {}", list.label()));
            }
        }
    }
    for list in [List::Hidden, List::Highlighted] {
        let (a, b): (HashSet<&String>, HashSet<&String>) = (list.names(mine).iter().collect(), list.names(theirs).iter().collect());
        names.extend(a.symmetric_difference(&b).filter(|n| !moved.contains(&n.to_lowercase())).map(|n| n.to_string()));
    }
    if names.is_empty() && (List::Hidden.names(mine) != List::Hidden.names(theirs) || List::Highlighted.names(mine) != List::Highlighted.names(theirs)) {
        names.push("order changed".into());
    }
    names
}

/// The NPC tags' file in the Highlights folder.
const HL_TAGS: &str = "groups_hl.json";

/// The most names the change sheet gives an area (see `Session::changes_named_by_area`).
const NAMED: usize = 5;

/// The areas in which `mine`, a changed `kind` file (a draft's), differs from `opened`,
/// the file it was changed from (`None`: there was none). Of preferences2, both areas
/// when either can't be read.
pub fn areas_changed(kind: FileKind, mine: &[u8], opened: Option<&[u8]>) -> Vec<Area> {
    match kind {
        FileKind::Preferences2 => match (Prefs::parse_any_version(mine), opened.map(Prefs::parse_any_version)) {
            (Ok(mine), Some(Ok(theirs))) => prefs_areas(&mine, &theirs),
            _ => vec![Area::BankTags, Area::GroundItems],
        },
        k => vec![Area::of_file(k)],
    }
}

impl Session {
    /// Reads `source`'s three files and its Highlights ([`read_highlights`]; first, with
    /// the three files in the same batch: the reads of them that follow come from a job's
    /// memory, `CachedFs`).
    pub fn load(fs: &dyn Fs, l: &Layout, source: SaveTarget) -> Session {
        let (hl_read, hl_base) = read_highlights_with(fs, l, &source, &game_paths(l, &source));
        let reads: HashMap<FileKind, Result<Option<Vec<u8>>, String>> =
            FileKind::ALL.into_iter().map(|k| (k, read(fs, l, &source, k))).collect();
        let original = reads
            .iter()
            .filter_map(|(k, r)| match r {
                Ok(Some(b)) => Some((*k, b.clone())),
                _ => None,
            })
            .collect();
        let unread = reads.iter().filter(|(_, r)| r.is_err()).map(|(k, _)| *k).collect();
        let revision = next_revision();
        let mut s = Session {
            swaps: parse_swaps(&reads[&FileKind::EntrySwaps], FileKind::EntrySwaps),
            swaps_alt: parse_swaps(&reads[&FileKind::EntrySwapsAlt], FileKind::EntrySwapsAlt),
            prefs: parse(&reads[&FileKind::Preferences2], Prefs::parse_any_version),
            source,
            original,
            baseline: HashMap::new(),
            dirty: OnceLock::new(),
            revision,
            unread,
            counts: HashMap::new(),
            undo: VecDeque::new(),
            redo: Vec::new(),
            snack: None,
            versions: Versions::default(),
            history_of: revision,
            tried: None,
            hl_base,
            hl_read: Arc::new(hl_read),
            hl_edits: HlEdits::default(),
            hl_view: OnceLock::new(),
            hl_reading: revision,
            hl_kept: BTreeSet::new(),
            hl_unreadable: None,
        };
        s.baseline = FileKind::ALL
            .into_iter()
            .filter_map(|k| match s.encoded(k) {
                Some(Ok(b)) => Some((k, b)),
                _ => None,
            })
            .collect();
        s
    }

    /// This session without its undo and redo steps (each a whole model): what a draft
    /// keeps of it, and what a disk check reads against. The same revision, files, edits
    /// and counts; put back in place of this session, it takes this one's history (see
    /// [`Self::keep_history_from`]).
    pub fn snapshot(&self) -> Session {
        Session {
            source: self.source.clone(),
            swaps: self.swaps.clone(),
            swaps_alt: self.swaps_alt.clone(),
            prefs: self.prefs.clone(),
            original: self.original.clone(),
            baseline: self.baseline.clone(),
            dirty: self.dirty.clone(),
            revision: self.revision,
            unread: self.unread.clone(),
            counts: self.counts.clone(),
            undo: VecDeque::new(),
            redo: Vec::new(),
            snack: None,
            versions: self.versions.clone(),
            history_of: self.revision,
            tried: None,
            hl_base: self.hl_base.clone(),
            hl_read: self.hl_read.clone(),
            hl_edits: self.hl_edits.clone(),
            // Worked out first, so both show the same view (`highlights`).
            hl_view: OnceLock::from(self.hl_state().clone()),
            hl_reading: self.hl_reading,
            hl_kept: self.hl_kept.clone(),
            hl_unreadable: self.hl_unreadable.clone(),
        }
    }

    /// `kind`'s bytes as read (or as a save wrote them); `None` if it was missing or
    /// couldn't be read.
    pub fn original(&self, kind: FileKind) -> Option<&[u8]> {
        self.original.get(&kind).map(Vec::as_slice)
    }

    /// Whether any file was read.
    pub fn read_any(&self) -> bool {
        !self.original.is_empty()
    }

    /// A save wrote `bytes` to `kind`, and its read-back is not taken in (it failed on
    /// another file): they are what is on disk now, so the next check doesn't take them
    /// for the game's changes. Not an edit: the model and what is unsaved stay.
    pub fn note_written(&mut self, kind: FileKind, bytes: Vec<u8>) {
        self.original.insert(kind, bytes);
    }

    /// Whether `other` is the same source and reads the same: every file encodes to the
    /// same bytes and is locked (or missing) alike. Swapping one for the other changes
    /// nothing the screens show.
    pub fn same_as(&self, other: &Session) -> bool {
        self.source == other.source
            && FileKind::ALL.into_iter().all(|k| self.encoded(k) == other.encoded(k) && self.locked_reason(k) == other.locked_reason(k))
    }

    /// No file could be read, and at least one read failed: a reading of this source
    /// that says nothing about its files (root was refused for a moment, say).
    pub fn nothing_read(&self) -> bool {
        self.original.is_empty() && !self.unread.is_empty()
    }

    /// After `saved` (this session's files read back from disk once a save wrote a
    /// snapshot of it) while this session was edited further. What is on disk now is
    /// every read-back file's baseline, so each parsed file takes its saved bytes as
    /// baseline and original: one that still reads as saved is no longer unsaved; one
    /// edited since stays unsaved against the saved bytes, so even an edit back to the
    /// bytes from before the save is written. A file the read-back couldn't parse is
    /// left as it was. The Highlights take the read-back's files as their base, with the
    /// edits made over it so that each Highlights file the save wrote (`hl_written`, by
    /// the names the carrying code gives them) or that is edited reads as it does here
    /// (see [`Self::carried_highlights`]): an edit made since the snapshot stays unsaved,
    /// one taking back what the save wrote included.
    pub fn adopt_saved(&mut self, saved: &Session, hl_written: &[(RelName, Vec<u8>)]) {
        for k in FileKind::ALL {
            let (Some(Ok(_)), Some(theirs)) = (self.encoded(k), saved.baseline.get(&k)) else { continue };
            self.baseline.insert(k, theirs.clone());
            match saved.original.get(&k) {
                Some(b) => self.original.insert(k, b.clone()),
                None => self.original.remove(&k),
            };
        }
        (self.hl_base, self.hl_read, self.hl_edits, self.hl_kept) = Self::carried_highlights(self, saved, hl_written);
        self.hl_view = OnceLock::new();
        self.dirty = OnceLock::new();
        self.clear_undo();
        // What was counted is saved now. A file edited since is still unsaved, but the
        // edits since can't be told apart: each area it differs in counts as one.
        self.counts.clear();
        self.count_highlight_areas();
        for k in self.dirty().into_iter().filter_map(|k| k.single()) {
            let areas = match (k, self.prefs.ok(), saved.prefs.ok()) {
                (FileKind::Preferences2, Some(mine), Some(theirs)) => prefs_areas(mine, theirs),
                _ => vec![Area::of_file(k)],
            };
            for a in areas {
                self.counts.insert(a, 1);
            }
        }
    }

    /// Counts one edit in `area`; see `commit`.
    fn note_edit(&mut self, area: Area) {
        *self.counts.entry(area).or_insert(0) += 1;
        // An unencodable file is unsaved only once edited (see `dirty`).
        self.dirty = OnceLock::new();
    }

    /// Edits not yet saved, over all areas; see `changes_by_area`.
    pub fn changes(&self) -> usize {
        self.changes_by_area().iter().map(|(_, n)| n).sum()
    }

    /// Edits not yet saved, per area (non-zero areas only, in `Area::ALL` order). An area
    /// that is as read counts 0 (see [`Self::areas_unsaved`]): edited back is not an edit.
    pub fn changes_by_area(&self) -> Vec<(Area, usize)> {
        let dirty = self.unsaved();
        Area::ALL
            .into_iter()
            .filter_map(|a| {
                let n = self.counts.get(&a).copied().unwrap_or(0);
                (n > 0 && dirty.areas.contains(&a)).then_some((a, n))
            })
            .collect()
    }

    /// [`Self::changes_by_area`], each area with the names that differ from the file as
    /// read: bank tags (added, removed or changed; a renamed tag by both names), swap
    /// lines (Swaps, Shift-click swaps), ground items (hidden or highlighted: added,
    /// removed, or moved from one list to the other, named once), NPC highlights ("Tagged
    /// Banker · Talk-to · Bank", "Untagged …") and tile markers ("Marked 2934, 3282 ·
    /// Ground", "Removed …", "Moved … to …"; no arrow: the UI fonts have none). A-Z, at
    /// most [`NAMED`], then "…". Worked out anew each call: for the change sheet, not
    /// for every frame of a screen.
    pub fn changes_named_by_area(&self) -> Vec<(Area, usize, Vec<String>)> {
        self.changes_by_area().into_iter().map(|(a, n)| (a, n, self.names_changed(a))).collect()
    }

    /// The names `area` differs in from the file as read (see `changes_named_by_area`).
    fn names_changed(&self, area: Area) -> Vec<String> {
        let as_read = area.kind().single().and_then(|k| self.baseline.get(&k));
        let mut names: Vec<String> = match area {
            Area::NpcHighlights | Area::TileMarkers => self.highlight_names(area),
            Area::Swaps | Area::ShiftSwaps => {
                let mine = if area == Area::Swaps { &self.swaps } else { &self.swaps_alt };
                let theirs = as_read.and_then(|b| SwapFile::parse_any_version(b).ok()).map(|f| f.lines).unwrap_or_default();
                let mine = mine.ok().map(|f| f.lines.as_slice()).unwrap_or_default();
                let (a, b): (HashSet<_>, HashSet<_>) = (mine.iter().collect(), theirs.iter().collect());
                a.symmetric_difference(&b).map(|l| l.name.clone()).collect()
            }
            Area::BankTags | Area::GroundItems => {
                let theirs = as_read.and_then(|b| Prefs::parse_any_version(b).ok());
                let (Some(mine), Some(theirs)) = (self.prefs.ok(), theirs) else { return Vec::new() };
                if area == Area::GroundItems {
                    ground_names_changed(mine, &theirs)
                } else {
                    let tags = |p: &Prefs| osrs_formats::read_tags(p).unwrap_or_default();
                    let (mine, theirs) = (tags(mine), tags(&theirs));
                    // A tag by its name; its slot is where it is stored, not a change.
                    let same = |t: &osrs_formats::BankTag, others: &[osrs_formats::BankTag]| {
                        others.iter().any(|o| o.name == t.name && o.icon == t.icon && o.items == t.items)
                    };
                    let added = mine.iter().filter(|t| !same(t, &theirs));
                    let removed = theirs.iter().filter(|t| !same(t, &mine));
                    added.chain(removed).map(|t| t.name.clone()).collect()
                }
            }
        };
        names.sort_by_key(|n| n.to_lowercase());
        if area == Area::GroundItems {
            // The game matches these in any case: a name moved in another case is one.
            names.dedup_by(|a, b| a.to_lowercase() == b.to_lowercase());
        } else {
            names.dedup();
        }
        if names.len() > NAMED {
            names.truncate(NAMED);
            names.push("…".into());
        }
        names
    }

    /// The Highlights entries `area` (NPC highlights or Tile markers) differs in from the
    /// folder as read (see `changes_named_by_area`). Not sorted.
    fn highlight_names(&self, area: Area) -> Vec<String> {
        let (HighlightsRead::Read(base), HighlightsRead::Read(mine)) = (&*self.hl_read, &*self.highlights()) else { return Vec::new() };
        if area == Area::NpcHighlights {
            let keys = |h: &Highlights| h.tags.iter().map(|t| t.key.clone()).collect::<HashSet<_>>();
            let (base_keys, mine_keys) = (keys(base), keys(mine));
            let tagged = mine.tags.iter().filter(|t| !base_keys.contains(&t.key)).map(|t| format!("Tagged {}", tag_words(t)));
            let untagged = base.tags.iter().filter(|t| !mine_keys.contains(&t.key)).map(|t| format!("Untagged {}", tag_words(t)));
            return tagged.chain(untagged).collect();
        }
        let keys = |h: &Highlights| h.markers.iter().map(|m| m.key.clone()).collect::<HashSet<_>>();
        let (base_keys, mine_keys) = (keys(base), keys(mine));
        let removed: Vec<&osrs_formats::TileMarker> = base.markers.iter().filter(|m| !mine_keys.contains(&m.key)).collect();
        let mut from: HashSet<&str> = HashSet::new();
        let mut names = Vec::new();
        for m in mine.markers.iter().filter(|m| !base_keys.contains(&m.key)) {
            let origin = self.hl_edits.moved.iter().find(|(a, _)| format!("{}|{}", a.file, a.line) == m.key).map(|(_, o)| format!("{}|{}", o.file, o.line));
            match origin.and_then(|o| removed.iter().find(|r| r.key == o)) {
                Some(r) => {
                    from.insert(&r.key);
                    names.push(format!("Moved {} to {}", marker_words(r), marker_words(m)));
                }
                None => names.push(format!("Marked {}", marker_words(m))),
            }
        }
        names.extend(removed.iter().filter(|r| !from.contains(r.key.as_str())).map(|r| format!("Removed {}", marker_words(r))));
        names
    }

    /// The areas with unsaved changes: those whose file is unsaved (see [`Self::dirty`]);
    /// of preferences2, the areas that differ from the file as read; of the Highlights,
    /// NPC highlights when `groups_hl.json` changes and Tile markers when a region file
    /// does. In `Area::ALL` order.
    pub fn areas_unsaved(&self) -> Vec<Area> {
        self.unsaved().areas.clone()
    }

    /// The files whose bytes on disk now differ from what this session read (or that
    /// appeared or went away). A read that fails counts as unchanged, so a flaky read
    /// never makes a reload. A file without edits that looks mid-write (cut short, say:
    /// the game or a restore is writing it) counts as unchanged too, so the next check
    /// reads it again once written; one with unsaved edits (see `dirty`) counts whatever
    /// it holds, so Save asks before writing over it. A swap file whose only flaw is a
    /// missing final newline (saved by Notepad) is mid-write only while the game runs:
    /// the game is asked then, and only then (a failed check counts as running).
    pub fn changed_on_disk(&self, fs: &dyn Fs, l: &Layout) -> Vec<FileKind> {
        let dirty = self.dirty();
        let mut running = None;
        let mut whole = |k: FileKind, now: &[u8]| {
            osrs_sync::looks_damaged(k, now).is_none()
                || (osrs_sync::looks_damaged_at_rest(k, now).is_none() && !*running.get_or_insert_with(|| fs.game_running().unwrap_or(true)))
        };
        FileKind::ALL
            .into_iter()
            .filter(|&k| match read(fs, l, &self.source, k) {
                Ok(Some(now)) => Some(&now) != self.original.get(&k) && (dirty.contains(&Kind::File(k)) || whole(k, &now)),
                Ok(None) => self.original.contains_key(&k),
                Err(_) => false,
            })
            .collect()
    }

    /// The files `other`, a read of the same files, read differently from this session
    /// (bytes, or which are there).
    pub fn kinds_differing(&self, other: &Session) -> Vec<FileKind> {
        FileKind::ALL.into_iter().filter(|k| self.original.get(k) != other.original.get(k)).collect()
    }

    /// Reads just `kinds` again (model, original and baseline), dropping their edits and
    /// counts; other files keep theirs.
    pub fn reload_kinds(&mut self, fs: &dyn Fs, l: &Layout, kinds: &[FileKind]) {
        for &k in kinds {
            let r = read(fs, l, &self.source, k);
            self.take_read(k, r);
        }
        self.clear_undo();
        self.bump();
    }

    /// `k` as `r` read it (model, original and baseline), its counts dropped; the caller
    /// clears the undo steps and bumps the revision.
    fn take_read(&mut self, k: FileKind, r: Result<Option<Vec<u8>>, String>) {
        match &r {
            Ok(Some(b)) => self.original.insert(k, b.clone()),
            _ => self.original.remove(&k),
        };
        if r.is_err() {
            self.unread.insert(k);
        } else {
            self.unread.remove(&k);
        }
        match k {
            FileKind::EntrySwaps | FileKind::EntrySwapsAlt => {
                let p = parse_swaps(&r, k);
                if k == FileKind::EntrySwaps {
                    self.swaps = p;
                } else {
                    self.swaps_alt = p;
                }
            }
            FileKind::Preferences2 => self.prefs = parse(&r, Prefs::parse_any_version),
        }
        match self.encoded(k) {
            Some(Ok(b)) => self.baseline.insert(k, b),
            _ => self.baseline.remove(&k),
        };
        self.counts.retain(|a, _| !a.in_file(k));
    }

    /// A draft's edits of `kind` put back over the file as read now, which the game
    /// changed since: `edited` (the draft's bytes, made over `opened`, the bytes the draft's
    /// session was opened from) merged with it as Keep my changes merges
    /// ([`Self::merge_with_disk`]: `opened` is the base, `edited` mine, the file now
    /// theirs). Afterwards the file now is what was read, and the merge is the unsaved
    /// model, counted as `apply_edits` counts. `None`, and nothing changes, when `kind`
    /// wasn't read now or can't be edited, or either draft side doesn't parse.
    pub fn merge_draft(&mut self, kind: FileKind, opened: &[u8], edited: &[u8]) -> Option<Merge> {
        if self.locked_reason(kind).is_some() {
            return None;
        }
        let now = self.original.get(&kind)?.clone();
        let mut trial = self.clone();
        trial.take_read(kind, Ok(Some(opened.to_vec())));
        if !trial.apply_edits([(kind, edited)]).is_empty() {
            return None;
        }
        let m = trial.merge_with_disk(kind, &now)?;
        *self = trial;
        Some(m)
    }

    /// Merges `kind`'s edits with `disk`, the file as it is on disk now, three ways (see
    /// `Prefs::merge`, `SwapFile::merge`): what was read is the base, the model is mine,
    /// `disk` is theirs. Afterwards `disk` is what was read (original and baseline) and the
    /// model is the merge: the user's changes, over the game's, still unsaved and counted
    /// as before; where both changed the same tag or menu (the returned clashes) the
    /// user's is taken. A new reading of the file, so no undo step of it goes back past
    /// it (those of the other files stay). `None`, and nothing changes, when `kind` isn't
    /// edited as parsed, is read only, or `disk` doesn't parse or is another version.
    pub fn merge_with_disk(&mut self, kind: FileKind, disk: &[u8]) -> Option<Merge> {
        let base = self.baseline.get(&kind)?;
        // One version on all three sides (see `version_clash`), and one that may be edited
        // (osrs-sync's rule, `Versions::check`).
        let one = same_version(&version_of(kind, base), &version_of(kind, disk)) && self.version(kind).is_some_and(|v| same_version(&v, &version_of(kind, base)));
        if !one || self.read_only(kind).is_some() || self.versions.check(kind, disk).is_err() {
            return None;
        }
        // Everything that can fail comes before the model is replaced.
        let (baseline, clashes) = match kind {
            FileKind::EntrySwaps | FileKind::EntrySwapsAlt => {
                let model = if kind == FileKind::EntrySwaps { &mut self.swaps } else { &mut self.swaps_alt };
                let theirs = parse_sorted(disk).ok()?;
                let mut m = SwapFile::merge(&parse_sorted(base).ok()?, model.ok()?, &theirs);
                let baseline = encode_sorted(&theirs).ok()?;
                sort_lines(&mut m.value);
                // The version as the game's file writes it ("01" stays "01").
                m.value.header = theirs.header.clone();
                *model = Parsed::Ok(m.value);
                (baseline, m.clashes)
            }
            FileKind::Preferences2 => {
                let theirs = Prefs::parse_any_version(disk).ok()?;
                let mut m = Prefs::merge(&Prefs::parse_any_version(base).ok()?, self.prefs.ok()?, &theirs);
                m.value.version = theirs.version;
                let baseline = theirs.to_bytes().ok()?;
                self.prefs = Parsed::Ok(m.value);
                (baseline, m.clashes)
            }
        };
        self.original.insert(kind, disk.to_vec());
        self.baseline.insert(kind, baseline);
        self.unread.remove(&kind);
        self.undo.retain(|s| s.model.kind() != Kind::File(kind));
        self.redo.retain(|s| s.model.kind() != Kind::File(kind));
        self.carry_counts(&[kind]);
        self.snack = None;
        self.bump();
        Some(Merge { clashes })
    }

    /// [`Self::merge_with_disk`] with `kind` as it is on disk now; `None` if it can't be
    /// read (or is missing).
    pub fn merge_from_disk(&mut self, fs: &dyn Fs, l: &Layout, kind: FileKind) -> Option<Merge> {
        let disk = read(fs, l, &self.source, kind).ok()??;
        self.merge_with_disk(kind, &disk)
    }

    /// A new revision: the models (or what they are measured against) changed. Everything
    /// that changes a model calls it, since `dirty()` is worked out once per revision (it
    /// runs every frame) and jobs compare revisions before replacing the session.
    fn bump(&mut self) {
        self.revision = next_revision();
        self.dirty = OnceLock::new();
    }

    /// Changes on every load, edit, undo, redo and discard, and is unique in this run: a
    /// session with the revision of an earlier snapshot (its clone) is that same session
    /// with no edit since. A job that started from a snapshot checks it before replacing the
    /// session, so edits made meanwhile (on another screen) are never lost.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Resets every file to what was loaded, and the Highlights to the folder as read,
    /// writing nothing: afterwards nothing is dirty. Callers holding view state tied to
    /// the models (selections, line numbers) must reset it as after a reload.
    pub fn discard(&mut self) {
        self.hl_edits = HlEdits::default();
        self.hl_view = OnceLock::new();
        for kind in FileKind::ALL {
            // A swaps file that wasn't there (started, or put in from a draft) goes again.
            if kind != FileKind::Preferences2 && !self.original.contains_key(&kind) && self.locked_reason(kind).is_none() {
                match kind {
                    FileKind::EntrySwaps => self.swaps = Parsed::Missing,
                    _ => self.swaps_alt = Parsed::Missing,
                }
                self.baseline.remove(&kind);
                continue;
            }
            let Some(b) = self.baseline.get(&kind) else { continue };
            // The baseline is what the parsed model encoded to, so it parses again.
            match kind {
                FileKind::EntrySwaps => self.swaps = parse(&Ok(Some(b.clone())), parse_sorted),
                FileKind::EntrySwapsAlt => self.swaps_alt = parse(&Ok(Some(b.clone())), parse_sorted),
                FileKind::Preferences2 => self.prefs = parse(&Ok(Some(b.clone())), Prefs::parse_any_version),
            }
        }
        self.counts.clear();
        self.clear_undo();
        self.bump();
    }

    /// Applies a draft's edited bytes as unsaved edits (see `drafts`), counting one per
    /// file (preferences2: one per area it differs in): each file's model
    /// becomes what its bytes parse to, marked changed, over the file read now. A locked
    /// file is never made an edit (it is never written), and bytes that don't parse are
    /// left out; their kinds are returned, as are those of a read-only file and of bytes in
    /// another version than the file read now (or, for a missing file, in a version not
    /// accepted). The caller decides whether a missing file may take a draft
    /// (`drafts::check`).
    pub fn apply_edits<'a>(&mut self, files: impl IntoIterator<Item = (FileKind, &'a [u8])>) -> Vec<FileKind> {
        let files: Vec<(FileKind, &[u8])> = files.into_iter().collect();
        let kinds: Vec<FileKind> = files.iter().map(|(k, _)| *k).collect();
        // A draft put back is not a step to undo: those files' steps go; the other files'
        // stay (a held file put in mid-session, I2).
        self.undo.retain(|s| files.iter().all(|(k, _)| s.model.kind() != Kind::File(*k)));
        self.redo.retain(|s| files.iter().all(|(k, _)| s.model.kind() != Kind::File(*k)));
        self.snack = None;
        let mut bad = Vec::new();
        for (kind, b) in files {
            // Only in the version of the file read now (any, if it is missing), and one
            // that may be edited.
            let v = version_of(kind, b);
            let other = self.version(kind).is_some_and(|now| !same_version(&now, &v));
            if self.locked_reason(kind).is_some() || self.read_only(kind).is_some() || other || !self.editable(kind, b) {
                bad.push(kind);
                continue;
            }
            let ok = match kind {
                FileKind::EntrySwaps => parse_sorted(b).map(|f| self.swaps = Parsed::Ok(f)).is_ok(),
                FileKind::EntrySwapsAlt => parse_sorted(b).map(|f| self.swaps_alt = Parsed::Ok(f)).is_ok(),
                FileKind::Preferences2 => Prefs::parse_any_version(b).map(|p| self.prefs = Parsed::Ok(p)).is_ok(),
            };
            if ok {
                self.bump();
                let as_read = || self.baseline.get(&kind).and_then(|b| Prefs::parse_any_version(b).ok());
                let areas = match (kind, self.prefs.ok()) {
                    (FileKind::Preferences2, Some(mine)) => as_read().map_or_else(|| vec![Area::of_file(kind)], |theirs| prefs_areas(mine, &theirs)),
                    _ => vec![Area::of_file(kind)],
                };
                for a in areas {
                    self.note_edit(a);
                }
            } else {
                bad.push(kind);
            }
        }
        let applied: Vec<FileKind> = kinds.into_iter().filter(|k| !bad.contains(k)).collect();
        self.carry_counts(&applied);
        bad
    }

    /// The undo and redo steps kept when `kinds` were read anew or put in (their own steps
    /// gone) take this session's counts of `kinds`: undoing another file's step then
    /// leaves theirs as they are now (as `keep_history_from` does).
    fn carry_counts(&mut self, kinds: &[FileKind]) {
        let of = |a: &Area| kinds.iter().any(|&k| a.in_file(k));
        let now: Vec<(Area, usize)> = self.counts.iter().filter(|(a, _)| of(a)).map(|(a, n)| (*a, *n)).collect();
        for s in self.undo.iter_mut().chain(self.redo.iter_mut()) {
            s.counts.retain(|a, _| !of(a));
            s.counts.extend(now.iter().copied());
        }
    }

    /// The one way to edit a model. `edit` gets `area`'s file's model as it is and a copy
    /// to change, and returns the snack (the Undo toast's text of a remove or reorder;
    /// see `take_snack`) or refuses (`Err`, returned as is). Only a copy that differs from
    /// the model is an edit, made whole here: the model as it was becomes an undo step
    /// (the steps undone can't be redone after it), the copy takes its place, the session
    /// gets a new revision (so a job started before never replaces it) and the edit is
    /// counted in `area`. Returns whether it was. A locked, missing or read-only file is
    /// never edited (`edit` doesn't run).
    ///
    /// The models change otherwise only by a new reading of the files, never an edit of
    /// the user's: load, `reload_kinds`, `merge_with_disk` (Keep my changes), `discard`,
    /// `apply_edits` and `merge_draft` (a draft put back), `undo` and `redo`. Each is in this module and
    /// gets a new revision too.
    pub fn commit<M: Editable, E>(&mut self, area: Area, edit: impl FnOnce(&M, &mut M) -> Result<Option<String>, E>) -> Result<bool, E> {
        let Some(kind) = area.kind().single() else {
            debug_assert!(false, "{area:?} is a Highlights edit");
            return Ok(false);
        };
        if self.tried_read_only(kind) {
            return Ok(false);
        }
        let Some(slot) = M::pick(&mut self.swaps, &mut self.swaps_alt, &mut self.prefs, kind) else {
            debug_assert!(false, "{area:?} is not an edit to a {}", std::any::type_name::<M>());
            return Ok(false);
        };
        let Some(now) = slot.ok() else { return Ok(false) };
        let mut trial = now.clone();
        let snack = edit(now, &mut trial)?;
        if trial == *now {
            return Ok(false);
        }
        let was = std::mem::replace(slot, Parsed::Ok(trial));
        self.step_made(M::kept(was, kind).0, area, snack);
        Ok(true)
    }

    /// An edit was made in `area`, `was` the model before it: `was` becomes an undo step
    /// (the steps undone can't be redone after it), `snack` the Undo toast's text, the
    /// session gets a new revision and the edit is counted.
    fn step_made(&mut self, was: Model, area: Area, snack: Option<String>) {
        self.undo.push_back(Step { model: was, counts: self.counts.clone() });
        if self.undo.len() > UNDO_STEPS {
            self.undo.pop_front();
        }
        self.redo.clear();
        self.snack = snack.map(|text| Snack { text });
        self.bump();
        self.note_edit(area);
    }

    /// Test-only: keeps `kind`'s model and counts as an undo step, as `commit` does, for
    /// the tests of undo itself.
    #[cfg(test)]
    fn push_undo(&mut self, kind: FileKind, area: Area, snack: Option<String>) {
        debug_assert!(area.in_file(kind), "{area:?} is not an edit to {kind:?}");
        self.undo.push_back(Step { model: self.model(Kind::File(kind)), counts: self.counts.clone() });
        if self.undo.len() > UNDO_STEPS {
            self.undo.pop_front();
        }
        self.redo.clear();
        self.snack = snack.map(|text| Snack { text });
    }

    /// Puts back the file (or the Highlights edits) of the last undo step, with the counts
    /// of then; returns its kind. A new revision, but not an edit: nothing is written.
    pub fn undo(&mut self) -> Option<Kind> {
        let step = self.undo.pop_back()?;
        let kind = step.model.kind();
        let back = self.restore(step);
        self.redo.push(back);
        Some(kind)
    }

    /// Makes again the edit the last undo took back; returns its kind.
    pub fn redo(&mut self) -> Option<Kind> {
        let step = self.redo.pop()?;
        let kind = step.model.kind();
        let back = self.restore(step);
        self.undo.push_back(back);
        Some(kind)
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    #[cfg(test)]
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// The snack of the latest remove or reorder, once.
    pub fn take_snack(&mut self) -> Option<Snack> {
        self.snack.take()
    }

    /// Whether `kind` is read only (see [`Session::read_only`]); if it is, an edit was
    /// tried on it, which the screen then says (see [`Session::take_tried`]). Every edit
    /// asks this first: a refused one is never silent.
    pub fn tried_read_only(&mut self, kind: FileKind) -> bool {
        let refused = self.read_only(kind).is_some();
        if refused {
            self.tried = Some(kind);
        }
        refused
    }

    /// The read-only file an edit was last tried on, once.
    pub fn take_tried(&mut self) -> Option<FileKind> {
        self.tried.take()
    }

    /// `kind`'s model (the Highlights: its edits) as it is now.
    fn model(&self, kind: Kind) -> Model {
        match kind {
            Kind::File(FileKind::EntrySwaps) => Model::Swaps(self.swaps.clone()),
            Kind::File(FileKind::EntrySwapsAlt) => Model::SwapsAlt(self.swaps_alt.clone()),
            Kind::File(FileKind::Preferences2) => Model::Prefs(self.prefs.clone()),
            Kind::Highlights => Model::Highlights(self.hl_edits.clone()),
        }
    }

    /// Puts `step` in place, a new revision; returns the state it replaced.
    fn restore(&mut self, step: Step) -> Step {
        let back = Step { model: self.model(step.model.kind()), counts: std::mem::replace(&mut self.counts, step.counts) };
        match step.model {
            Model::Swaps(m) => self.swaps = m,
            Model::SwapsAlt(m) => self.swaps_alt = m,
            Model::Prefs(m) => self.prefs = m,
            Model::Highlights(e) => {
                // Kept since before a rebase, its edits are fitted to the folder as read now
                // (a remove follows its entry to the line the game wrote; see
                // `prune_highlight_edits`).
                self.hl_edits = e;
                self.prune_highlight_edits();
                self.hl_view = OnceLock::new();
            }
        }
        self.snack = None;
        self.bump();
        back
    }

    fn clear_undo(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.snack = None;
    }

    pub fn swaps(&self) -> &Parsed<SwapFile> {
        &self.swaps
    }

    pub fn swaps_alt(&self) -> &Parsed<SwapFile> {
        &self.swaps_alt
    }

    pub fn prefs(&self) -> &Parsed<Prefs> {
        &self.prefs
    }

    /// The Highlights as shown: the folder as read with the edits made over it (or why it
    /// couldn't be read). The same `Arc` until the folder is read again or the edits
    /// change, so a view keyed on it is worked out once for each.
    pub fn highlights(&self) -> Arc<HighlightsRead> {
        self.hl_state().read.clone()
    }

    /// The Highlights folder as read, the base of the edits: what it reads as, and its
    /// files (see [`read_highlights`]).
    pub fn highlights_base(&self) -> (HighlightsRead, FileSet) {
        ((*self.hl_read).clone(), self.hl_base.clone())
    }

    /// The Highlights files as read, the base of the edits (see [`Self::highlights_base`]).
    pub fn highlights_base_files(&self) -> &FileSet {
        &self.hl_base
    }

    /// The Highlights folder as read again (`read`, its `files`; see [`read_highlights`])
    /// takes the place of the base, and the edits are applied over it: the game's changes
    /// show, and the user's stay unsaved. An edit the game made too (a tag it added, a
    /// marker it removed) is no longer one. A file whose edits no longer apply (it no
    /// longer reads, or would grow past 1 MiB) keeps the base it had: those files are
    /// returned, by their own names. A folder that can't be read while there are edits
    /// (su refused for a moment, say) changes nothing but noting why: a save writes none
    /// of the Highlights until they read again, and nothing is kept on its account (the
    /// game may not have changed them at all). The undo steps that no longer apply go; the others stay. Not an
    /// edit, so the revision stays (as when the folder was only shown), unless an undo or
    /// redo step went: then the snack goes and the revision is new, so an Undo toast shown
    /// before (kept by revision) can't undo another edit. Nothing changes when it reads as
    /// before.
    pub fn rebase_highlights(&mut self, read: HighlightsRead, files: FileSet) -> Vec<String> {
        if files == self.hl_base && read == *self.hl_read {
            // As read before: any file kept takes the edits again (a file is kept only
            // while its base is not what was read).
            self.hl_kept.clear();
            self.hl_unreadable = None;
            return Vec::new();
        }
        let edited: Vec<String> = self.hl_edits.files().into_iter().map(str::to_string).collect();
        let mut kept = Vec::new();
        self.hl_unreadable = None;
        match read {
            HighlightsRead::Unreadable(why) if !edited.is_empty() => {
                log::warn!("the Highlights couldn't be read again, so the edits stay over them as read before: {why}");
                self.hl_unreadable = Some(why);
                return Vec::new();
            }
            HighlightsRead::Unreadable(_) => {
                self.hl_base = FileSet::new();
                self.hl_read = Arc::new(read);
            }
            HighlightsRead::Read(_) => {
                let mut base = files;
                for f in edited {
                    if hl_apply(&base, &self.hl_edits.of_file(&f)).is_ok() {
                        continue;
                    }
                    if let Some(rel) = hl_rel(&f) {
                        match self.hl_base.get(&rel) {
                            Some(old) => base.insert(rel, old.clone()),
                            None => base.remove(&rel),
                        };
                    }
                    kept.push(f);
                }
                self.hl_read = Arc::new(if kept.is_empty() { read } else { read_of(&base) });
                self.hl_base = base;
            }
        }
        self.hl_kept = kept.iter().cloned().collect();
        self.prune_highlight_edits();
        let undo: VecDeque<Step> = self.undo.iter().filter(|s| self.step_applies(s)).cloned().collect();
        let redo: Vec<Step> = self.redo.iter().filter(|s| self.step_applies(s)).cloned().collect();
        let dropped = undo.len() != self.undo.len() || redo.len() != self.redo.len();
        (self.undo, self.redo) = (undo, redo);
        self.hl_view = OnceLock::new();
        self.dirty = OnceLock::new();
        if dropped {
            self.snack = None;
            self.bump();
        }
        kept
    }

    /// Whether it holds edits a draft keeps: unsaved changes, or Highlights edits that
    /// change no file now (a remove of a file the folder lacks for the moment, kept until
    /// it reads again: see `prune_highlight_edits`).
    pub fn has_edits(&self) -> bool {
        !self.dirty().is_empty() || !self.hl_edits.is_empty()
    }

    /// The Highlights edits as a draft keeps them: the lines added, then those removed.
    pub fn highlight_ops(&self) -> Vec<HlOp> {
        let e = &self.hl_edits;
        e.add.iter().cloned().map(HlOp::Add).chain(e.remove.iter().cloned().map(HlOp::Remove)).collect()
    }

    /// A draft's Highlights edits `ops` put back over the folder as read now, as a rebase
    /// keeps edits over the game's changes: a remove takes out the lines of its entry the
    /// folder has now (the game may have written it anew) and is none when it has none; an
    /// add of an entry the folder has already is none. The ops of a file that can't take
    /// them now (it no longer reads, or would grow past 1 MiB; or the whole folder can't
    /// be read) are left out. Returns how many edits went in (those the folder doesn't
    /// hold already) and how many were left out, and from how many files. Not an undo
    /// step (as files put back from a draft aren't): the Highlights steps go, and each
    /// area with edits counts one. A new revision when any edit went in; nothing changes
    /// otherwise.
    pub fn apply_highlight_ops(&mut self, ops: &[HlOp]) -> HlApplied {
        let mut out = HlApplied::default();
        if ops.is_empty() {
            return out;
        }
        if !matches!(*self.hl_read, HighlightsRead::Read(_)) {
            let files: BTreeSet<&str> = ops.iter().map(|o| o.edit().file.as_str()).collect();
            return HlApplied { applied: 0, skipped: ops.len(), skipped_files: files.len() };
        }
        let mut edits = self.hl_edits.clone();
        let files: BTreeSet<&str> = ops.iter().map(|o| o.edit().file.as_str()).collect();
        for f in files {
            let mut trial = edits.clone();
            let of: Vec<&HlOp> = ops.iter().filter(|o| o.edit().file == f).collect();
            for op in &of {
                match op {
                    HlOp::Add(e) => trial.add(e.clone(), None),
                    HlOp::Remove(e) => {
                        trial.remove(e.clone());
                    }
                }
            }
            match hl_apply(&self.hl_base, &trial.of_file(f)) {
                Ok(_) => edits = trial,
                Err(e) => {
                    log::warn!("draft: {} Highlights edits not restored: {e}", of.len());
                    out.skipped += of.len();
                    out.skipped_files += 1;
                }
            }
        }
        let was = std::mem::replace(&mut self.hl_edits, edits);
        self.prune_highlight_edits();
        let e = &self.hl_edits;
        out.applied = e.add.difference(&was.add).count() + e.remove.difference(&was.remove).count();
        if self.hl_edits == was {
            return out;
        }
        self.undo.retain(|s| s.model.kind() != Kind::Highlights);
        self.redo.retain(|s| s.model.kind() != Kind::Highlights);
        self.snack = None;
        self.hl_view = OnceLock::new();
        self.bump();
        self.count_highlight_areas();
        out
    }

    /// The Highlights folder read anew (`read`, its `files`), its edits dropped with their
    /// undo steps and counts (a restore of it): a new revision.
    pub fn reload_highlights(&mut self, read: HighlightsRead, files: FileSet) {
        self.hl_reading = next_revision();
        self.hl_kept.clear();
        self.hl_unreadable = None;
        self.hl_base = files;
        self.hl_read = Arc::new(read);
        self.hl_edits = HlEdits::default();
        self.hl_view = OnceLock::new();
        self.undo.retain(|s| s.model.kind() != Kind::Highlights);
        self.redo.retain(|s| s.model.kind() != Kind::Highlights);
        self.counts.retain(|a, _| a.kind() != Kind::Highlights);
        for s in self.undo.iter_mut().chain(self.redo.iter_mut()) {
            s.counts.retain(|a, _| a.kind() != Kind::Highlights);
        }
        self.snack = None;
        self.bump();
    }

    /// The Highlights files whose edits can't be saved: the game changed them since they
    /// were read, and the edits no longer apply to its version (it no longer reads, say),
    /// so a rebase kept their old base (see [`Self::rebase_highlights`]). By their own
    /// names. Save offers only "Use the game's" for them ([`Self::drop_highlight_edits`]).
    pub fn highlights_kept(&self) -> Vec<String> {
        let edited = self.hl_edits.files();
        self.hl_kept.iter().filter(|f| edited.contains(f.as_str())).cloned().collect()
    }

    /// "Use the game's" for the Highlights files `files` (their own names): their edits
    /// go, from the undo and redo steps too, so the next rebase takes the game's version
    /// of them; a marker moved into or out of one of them goes back whole (its other
    /// file's half too: else it would be in both places). A new revision.
    pub fn drop_highlight_edits(&mut self, files: &[String]) {
        let strip = |e: &mut HlEdits| {
            let across: Vec<(LineEdit, LineEdit)> = e.moved.iter().filter(|(a, r)| files.contains(&a.file) || files.contains(&r.file)).map(|(a, r)| (a.clone(), r.clone())).collect();
            for (a, r) in across {
                e.add.remove(&a);
                e.remove.remove(&r);
                e.moved.remove(&a);
            }
            e.add.retain(|x| !files.contains(&x.file));
            e.remove.retain(|x| !files.contains(&x.file));
            e.moved.retain(|a, _| !files.contains(&a.file));
        };
        strip(&mut self.hl_edits);
        for s in self.undo.iter_mut().chain(self.redo.iter_mut()) {
            if let Model::Highlights(e) = &mut s.model {
                strip(e);
            }
        }
        self.hl_kept.retain(|f| !files.contains(f));
        self.hl_view = OnceLock::new();
        self.snack = None;
        self.bump();
    }

    /// A save that failed on other files wrote `written` (Highlights files, by the names
    /// the carrying code gives them, and their bytes): they are the base of those files
    /// now, and the edits (and those of the undo and redo steps) are made over it, so
    /// each file still reads as edited, and what was written is never written again nor
    /// lost (see [`hl_retarget`]). Not an edit: the revision and what is shown stay.
    pub fn note_written_highlights(&mut self, written: &[(RelName, Vec<u8>)]) {
        if written.is_empty() || !matches!(*self.hl_read, HighlightsRead::Read(_)) {
            return;
        }
        let mut base = self.hl_base.clone();
        base.extend(written.iter().cloned());
        let files: BTreeSet<String> = written.iter().map(|(n, _)| bare(n).to_string()).collect();
        let old = std::mem::replace(&mut self.hl_base, base);
        self.hl_edits = hl_retarget(&old, &self.hl_edits, &self.hl_base, &files);
        for s in self.undo.iter_mut().chain(self.redo.iter_mut()) {
            if let Model::Highlights(e) = &mut s.model {
                *e = hl_retarget(&old, e, &self.hl_base, &files);
            }
        }
        self.hl_read = Arc::new(read_of(&self.hl_base));
        self.hl_kept.retain(|f| !files.contains(f));
        self.hl_view = OnceLock::new();
        self.dirty = OnceLock::new();
    }

    /// The Highlights as read in `new` (this source read back after a save that wrote
    /// `written`, by the names the carrying code gives them), with `old`'s edits made over
    /// it: its base, what it reads as, the edits and the files kept (see `hl_kept`). Each
    /// file written or edited ends up reading as `old` showed it (see [`hl_retarget`]),
    /// so an edit made after the save's snapshot (even one taking back what the save
    /// wrote) stays unsaved. A read-back whose Highlights can't be read (the save went
    /// through: the game didn't change them) keeps `old`'s base with the bytes written
    /// over it, and the edits made over that: nothing is kept on its account, and the next
    /// disk check reads them again.
    fn carried_highlights(old: &Session, new: &Session, written: &[(RelName, Vec<u8>)]) -> (FileSet, Arc<HighlightsRead>, HlEdits, BTreeSet<String>) {
        let files: BTreeSet<String> = written.iter().map(|(n, _)| bare(n).to_string()).collect();
        match &*new.hl_read {
            HighlightsRead::Unreadable(why) if !old.hl_edits.is_empty() && matches!(*old.hl_read, HighlightsRead::Read(_)) => {
                log::warn!("the Highlights couldn't be read back after the save, so the edits stay over them as written: {why}");
                let mut base = old.hl_base.clone();
                base.extend(written.iter().cloned());
                let edits = hl_retarget(&old.hl_base, &old.hl_edits, &base, &files);
                let kept = old.hl_kept.iter().filter(|f| !files.contains(*f)).cloned().collect();
                let read = Arc::new(read_of(&base));
                (base, read, edits, kept)
            }
            _ => (new.hl_base.clone(), new.hl_read.clone(), hl_retarget(&old.hl_base, &old.hl_edits, &new.hl_base, &files), new.hl_kept.clone()),
        }
    }

    /// `old`'s Highlights edits carried onto this session, `old`'s source read back after
    /// a save that wrote `written` (see [`Self::carried_highlights`]): none when the save
    /// wrote them all. Those left are unsaved, one change per area.
    pub fn carry_highlight_edits(&mut self, old: &Session, written: &[(RelName, Vec<u8>)]) {
        if old.hl_edits.is_empty() || old.source != self.source {
            return;
        }
        (self.hl_base, self.hl_read, self.hl_edits, self.hl_kept) = Self::carried_highlights(old, self, written);
        self.hl_view = OnceLock::new();
        self.dirty = OnceLock::new();
        self.count_highlight_areas();
    }

    /// Each Highlights area with unsaved edits counts one (what was counted before can't
    /// be told apart now); the others none.
    fn count_highlight_areas(&mut self) {
        self.counts.retain(|a, _| a.kind() != Kind::Highlights);
        for a in self.areas_unsaved().into_iter().filter(|a| a.kind() == Kind::Highlights) {
            self.counts.insert(a, 1);
        }
        self.dirty = OnceLock::new();
    }

    /// The Highlights shown and the files the edits change, worked out once per change of
    /// the base or the edits. Edits that don't apply (none should: each was tried when
    /// made, and a rebase keeps what they need) show the base alone.
    fn hl_state(&self) -> &HlView {
        self.hl_view.get_or_init(|| {
            let base = || HlView { read: self.hl_read.clone(), changed: BTreeMap::new() };
            if self.hl_edits.is_empty() {
                return base();
            }
            match hl_apply(&self.hl_base, &self.hl_edits) {
                Ok(changed) => {
                    let unchanged = self.hl_base.iter().map(|(n, d)| (bare(n), d.as_slice())).filter(|(n, _)| !changed.contains_key(*n));
                    let read = Highlights::from_files(unchanged.chain(changed.iter().map(|(n, d)| (n.as_str(), d.as_slice()))));
                    HlView { read: Arc::new(HighlightsRead::Read(read)), changed }
                }
                Err(e) => {
                    log::warn!("the Highlights edits don't apply, so they aren't shown: {e}");
                    base()
                }
            }
        })
    }

    /// Whether Highlights edits `e` apply to the folder as read (none always do).
    fn hl_applies(&self, e: &HlEdits) -> bool {
        e.is_empty() || (matches!(*self.hl_read, HighlightsRead::Read(_)) && hl_apply(&self.hl_base, e).is_ok())
    }

    /// Whether undo step `s` can still be put back: any file's; a Highlights one while its
    /// edits apply.
    fn step_applies(&self, s: &Step) -> bool {
        match &s.model {
            Model::Highlights(e) => self.hl_applies(e),
            _ => true,
        }
    }

    /// Fits the Highlights edits to the folder as read now. A remove takes out the lines
    /// of its entry the folder has (the game may have written it anew: padded, or
    /// `1,3,5` for `1,03,5`), and goes when it has none; an add of an entry the folder has
    /// goes (the game made the same change). So an entry the user took off never comes
    /// back by a rewrite, and a later change of the game's is never undone. A remove of a
    /// file the folder doesn't have at all stays as it is (see below).
    fn prune_highlight_edits(&mut self) {
        let HighlightsRead::Read(base) = &*self.hl_read else { return };
        if self.hl_edits.is_empty() {
            return;
        }
        // Each file's lines as the folder has them, with their entries: worked out once
        // here from the folder as read (as `hl_entry` would read each line).
        let mut by_file: HashMap<&str, Vec<(&str, HlEntry)>> = HashMap::new();
        for t in &base.tags {
            by_file.entry(HL_TAGS).or_default().push((t.line.as_str(), HlEntry::Tag(t.name.clone(), t.options.clone())));
        }
        for m in &base.markers {
            if let Some((f, _)) = m.key.split_once('|') {
                by_file.entry(f).or_default().push((m.line.as_str(), HlEntry::Tile(m.plane, m.x, m.y)));
            }
        }
        // The lines of `e`'s file the folder has with `e`'s line or entry: `e`'s own line
        // alone when it has it.
        let lines_of = |e: &LineEdit| -> Vec<LineEdit> {
            let file = if osrs_formats::region_of(&e.file).is_some() { e.file.as_str() } else { HL_TAGS };
            let Some(lines) = by_file.get(file) else { return Vec::new() };
            if lines.iter().any(|(l, _)| *l == e.line) {
                return vec![e.clone()];
            }
            let Some(entry) = hl_entry(e) else { return Vec::new() };
            lines.iter().filter(|(_, x)| *x == entry).map(|(l, _)| LineEdit { file: e.file.clone(), line: (*l).to_string() }).collect()
        };
        // A file not in the folder as read at all (caught as the game makes it anew, or
        // deleted): a remove of it, and its move, stay as they are until it reads again
        // (they write nothing while it is missing). Not told by `by_file`: a file there
        // with no lines is in neither.
        let base_files = &self.hl_base;
        let missing = |e: &LineEdit| hl_rel(&e.file).is_some_and(|rel| !base_files.contains_key(&rel));
        let e = &mut self.hl_edits;
        let mut remove = BTreeSet::new();
        let mut moved_from = BTreeMap::new();
        for r in &e.remove {
            if missing(r) {
                moved_from.insert(r.clone(), r.clone());
                remove.insert(r.clone());
                continue;
            }
            let now = lines_of(r);
            if let Some(first) = now.first() {
                moved_from.insert(r.clone(), first.clone());
            }
            remove.extend(now);
        }
        e.remove = remove;
        e.add.retain(|a| lines_of(a).is_empty());
        let moved = std::mem::take(&mut e.moved);
        e.moved = moved.into_iter().filter_map(|(a, o)| Some((a, moved_from.get(&o)?.clone()))).filter(|(a, _)| e.add.contains(a)).collect();
    }

    /// Test-only: replaces the parsed prefs (e.g. with `Locked`) without marking it changed.
    #[cfg(test)]
    pub(crate) fn set_prefs_for_test(&mut self, p: Parsed<Prefs>) {
        self.prefs = p;
        self.dirty = OnceLock::new();
    }

    // Test-only: the models for editing in place, for this module's tests (each a new
    // revision). Everything else edits through `commit`.

    #[cfg(test)]
    fn swaps_mut(&mut self) -> Option<&mut SwapFile> {
        self.bump();
        self.swaps.ok_mut()
    }

    #[cfg(test)]
    fn swaps_alt_mut(&mut self) -> Option<&mut SwapFile> {
        self.bump();
        self.swaps_alt.ok_mut()
    }

    #[cfg(test)]
    fn prefs_mut(&mut self) -> Option<&mut Prefs> {
        self.bump();
        self.prefs.ok_mut()
    }

    /// Whether [`Self::start_swaps_alt`] would: entryswapsalt is missing, and entryswaps
    /// reads in the version this app knows, whose header the new file takes.
    pub fn can_start_swaps_alt(&self) -> bool {
        self.swaps_alt == Parsed::Missing && self.swaps.ok().is_some_and(|f| f.header == SwapFile::VERSION)
    }

    /// Starts Shift-click swaps for an account with no entryswapsalt: an empty file to
    /// edit. Not an edit by itself: its baseline is the empty file, so nothing is unsaved
    /// (or written by Save) until it has a line. Discard and reload take it back to
    /// missing. Returns whether it did (see [`Self::can_start_swaps_alt`]).
    pub fn start_swaps_alt(&mut self) -> bool {
        if !self.can_start_swaps_alt() {
            return false;
        }
        let file = SwapFile { header: SwapFile::VERSION.into(), lines: Vec::new() };
        let Ok(empty) = encode_sorted(&file) else { return false };
        self.baseline.insert(FileKind::EntrySwapsAlt, empty);
        self.swaps_alt = Parsed::Ok(file);
        self.bump();
        true
    }

    /// The current encoding of `kind`, or `None` if it is locked or missing.
    fn encoded(&self, kind: FileKind) -> Option<Result<Vec<u8>, FormatError>> {
        match kind {
            FileKind::EntrySwaps => self.swaps.ok().map(encode_sorted),
            FileKind::EntrySwapsAlt => self.swaps_alt.ok().map(encode_sorted),
            FileKind::Preferences2 => self.prefs.ok().map(|p| self.prefs_bytes(p)),
        }
    }

    /// `p`'s bytes, with one rule: an empty hidden or highlighted ground items section the
    /// file as read didn't have is left out (hiding or highlighting an item on a fresh
    /// account, then taking it off again, is no edit; see `Prefs::hidden_ground_items_mut`).
    fn prefs_bytes(&self, p: &Prefs) -> Result<Vec<u8>, FormatError> {
        use osrs_formats::{HIDDEN_GROUND_ITEMS, HIGHLIGHTED_GROUND_ITEMS};
        let ground = |kind: u16| kind == HIDDEN_GROUND_ITEMS || kind == HIGHLIGHTED_GROUND_ITEMS;
        if !p.tail.iter().any(|t| ground(t.kind) && t.names.is_empty()) {
            return p.to_bytes();
        }
        let Some(as_read) = self.baseline.get(&FileKind::Preferences2).and_then(|b| Prefs::parse_any_version(b).ok()) else {
            return p.to_bytes();
        };
        let mut p = p.clone();
        p.tail.retain(|t| !(ground(t.kind) && t.names.is_empty() && as_read.tail.iter().all(|r| r.kind != t.kind)));
        p.to_bytes()
    }

    /// The version of `kind` as read, when it reads cleanly but osrs-sync's rule
    /// (`Versions::check` over the bytes read) doesn't let it be written: the file is read
    /// only until that version is accepted. Nothing edits it, a draft doesn't go into it
    /// and a save leaves it as it is.
    pub fn read_only(&self, kind: FileKind) -> Option<String> {
        match self.versions.check(kind, self.original.get(&kind)?) {
            Err(Unusable { clean: true, version }) => Some(version),
            _ => None,
        }
    }

    /// The versions the user said to edit anyway (see `versions`); the files read in one
    /// of them are no longer read only. Not an edit.
    pub fn set_versions(&mut self, v: &Versions) {
        self.versions = v.clone();
    }

    /// `old`'s undo and redo steps, when this session is `old` read again in a job (its
    /// snapshot, with some files read again or merged): those of the files that read as
    /// `old` read them. A step of a file read again would put back an older reading, so
    /// it goes; in the steps kept, the counts of those files are this session's. The
    /// Highlights steps (edits, not files) are kept while they still apply to this
    /// session's Highlights as read (see [`Self::rebase_highlights`]), unless its
    /// Highlights were read anew dropping the edits (`reload_highlights`); when one that
    /// was kept goes, the revision is new. Any other session (a fresh read, `old` edited
    /// since) takes nothing.
    pub fn keep_history_from(&mut self, old: &Session) {
        if self.history_of != old.revision || self.source != old.source {
            return;
        }
        let same = |k: &FileKind| self.original.get(k) == old.original.get(k) && self.baseline.get(k) == old.baseline.get(k);
        let mut kept: HashSet<Kind> = FileKind::ALL.into_iter().filter(same).map(Kind::File).collect();
        if self.hl_reading == old.hl_reading {
            kept.insert(Kind::Highlights);
        }
        let counts = &self.counts;
        let carry = |s: &Step| {
            let applies = kept.contains(&s.model.kind()) && self.step_applies(s);
            applies.then(|| {
                let mut s = s.clone();
                s.counts.retain(|a, _| kept.contains(&a.kind()));
                s.counts.extend(counts.iter().filter(|(a, _)| !kept.contains(&a.kind())).map(|(a, n)| (*a, *n)));
                s
            })
        };
        let undo: VecDeque<Step> = old.undo.iter().filter_map(carry).collect();
        let redo: Vec<Step> = old.redo.iter().filter_map(carry).collect();
        // A Highlights step that no longer applies went, though the revision may still be
        // `old`'s (no file read again): a new one, so an Undo toast shown before (kept by
        // revision) can't undo another edit (as in `rebase_highlights`).
        let hl = |s: &Step| s.model.kind() == Kind::Highlights;
        let hl_dropped = kept.contains(&Kind::Highlights)
            && (old.undo.iter().filter(|s| hl(s)).count() != undo.iter().filter(|s| hl(s)).count()
                || old.redo.iter().filter(|s| hl(s)).count() != redo.iter().filter(|s| hl(s)).count());
        self.undo = undo;
        self.redo = redo;
        if hl_dropped {
            self.snack = None;
            self.bump();
        }
    }

    /// The version of `kind`'s model, known or not (`None`: locked or missing).
    fn version(&self, kind: FileKind) -> Option<String> {
        match kind {
            FileKind::EntrySwaps => self.swaps.ok().map(|f| f.header.clone()),
            FileKind::EntrySwapsAlt => self.swaps_alt.ok().map(|f| f.header.clone()),
            FileKind::Preferences2 => self.prefs.ok().map(|p| p.version.to_string()),
        }
    }

    /// Whether `data`, a `kind` file, may be edited: osrs-sync's rule
    /// (`Versions::check`) lets it be written.
    fn editable(&self, kind: FileKind, data: &[u8]) -> bool {
        self.versions.check(kind, data).is_ok()
    }

    /// `kind`'s version as read and the version of `disk`, the file on disk now, when they
    /// differ: edits made in one version are never merged with, or written over, another.
    /// Every `disk` that isn't damaged has a version (see
    /// `osrs_sync::looks_damaged_at_rest`: a save runs with the game closed, so a missing
    /// final newline is no damage): one that doesn't read cleanly in it (a new layout) is
    /// another version too, never merged with nor written over.
    pub fn version_clash(&self, kind: FileKind, disk: &[u8]) -> Option<(String, String)> {
        if osrs_sync::looks_damaged_at_rest(kind, disk).is_some() {
            return None;
        }
        let (mine, theirs) = (self.version(kind)?, version_of(kind, disk));
        (!same_version(&mine, &theirs)).then_some((mine, theirs))
    }

    /// Why `kind` can't be edited, if it is locked.
    pub fn locked_reason(&self, kind: FileKind) -> Option<&str> {
        match kind {
            FileKind::EntrySwaps => self.swaps.locked(),
            FileKind::EntrySwapsAlt => self.swaps_alt.locked(),
            FileKind::Preferences2 => self.prefs.locked(),
        }
    }

    /// The kinds with unsaved edits: parsed files that encode differently from the
    /// baseline, or can't be encoded once edited (as read, such a file holds nothing of
    /// the user's); the Highlights when its edits change a file of it. Edited back to how
    /// it was opened, by hand or by undo, a kind is not unsaved. Worked out once per
    /// revision, so safe every frame.
    pub fn dirty(&self) -> Vec<Kind> {
        self.unsaved().kinds.clone()
    }

    /// [`Self::dirty`] and [`Self::areas_unsaved`], as of this revision.
    fn unsaved(&self) -> &Dirty {
        self.dirty.get_or_init(|| {
            let edited = |k: FileKind| self.counts.iter().any(|(a, n)| a.in_file(k) && *n > 0);
            let files: Vec<FileKind> = FileKind::ALL
                .into_iter()
                .filter(|&k| match self.encoded(k) {
                    Some(Ok(b)) => self.baseline.get(&k) != Some(&b),
                    Some(Err(_)) => edited(k),
                    None => false,
                })
                .collect();
            let prefs_areas = if files.contains(&FileKind::Preferences2) {
                let as_read = self.baseline.get(&FileKind::Preferences2).and_then(|b| Prefs::parse_any_version(b).ok());
                match (self.prefs.ok(), as_read) {
                    (Some(mine), Some(theirs)) => prefs_areas(mine, &theirs),
                    // Unencodable or without a baseline: both may differ.
                    _ => vec![Area::BankTags, Area::GroundItems],
                }
            } else {
                Vec::new()
            };
            let changed = &self.hl_state().changed;
            let areas = Area::ALL
                .into_iter()
                .filter(|a| match a {
                    Area::Swaps | Area::ShiftSwaps => a.kind().single().is_some_and(|k| files.contains(&k)),
                    Area::BankTags | Area::GroundItems => prefs_areas.contains(a),
                    Area::NpcHighlights => changed.keys().any(|f| osrs_formats::region_of(f).is_none()),
                    Area::TileMarkers => changed.keys().any(|f| osrs_formats::region_of(f).is_some()),
                })
                .collect();
            let mut kinds: Vec<Kind> = files.into_iter().map(Kind::File).collect();
            if !changed.is_empty() {
                kinds.push(Kind::Highlights);
            }
            Dirty { kinds, areas }
        })
    }

    /// Why the edits can't be saved, in plain words naming the text and where (`None` when
    /// they can). Shown to the person who typed the text; never logged. The file says
    /// where the text is; within preferences2 the area (bank tag, hidden or highlighted ground item) is
    /// told by the text, since the format error carries only the text.
    pub fn save_error(&self) -> Option<String> {
        FileKind::ALL.into_iter().find_map(|kind| {
            let e = self.encoded(kind)?.err()?;
            let ground = match (&e, self.prefs.ok()) {
                (FormatError::Unencodable { text }, Some(p)) => {
                    use crate::ground_state::List;
                    [List::Hidden, List::Highlighted].into_iter().find(|l| l.names(p).contains(text))
                }
                _ => None,
            };
            Some(error_text(kind, &e, ground))
        })
    }

    /// The bytes to write: parsed and changed files only, never a read-only one.
    pub fn encode(&self) -> Result<Vec<(FileKind, Vec<u8>)>, FormatError> {
        let mut out = Vec::new();
        for kind in FileKind::ALL.into_iter().filter(|&k| self.read_only(k).is_none()) {
            if let Some(r) = self.encoded(kind) {
                let b = r?;
                if self.baseline.get(&kind) != Some(&b) {
                    out.push((kind, b));
                }
            }
        }
        Ok(out)
    }

    /// Writes the changed files and the Highlights files the edits change to `source`
    /// (see `save_profile`; a game target also updates `current/`, and saving into the PC
    /// client's folder is refused while the game runs). Locked and missing files are never
    /// written, nor a Highlights file kept (see [`Self::highlights_kept`]), nor any while
    /// the Highlights can't be read now (see [`Self::rebase_highlights`]): a failed line
    /// says so.
    pub fn save(&self, fs: &dyn Fs, l: &Layout, now: DateTime<Utc>) -> Result<Report, Refused> {
        let files = match self.encode() {
            Ok(f) => f,
            Err(e) => {
                // The error quotes the user's text: the log only says what kind it is.
                let kind = error_kind(&e);
                let mut rep = Report::default();
                rep.fail_private(format!("Nothing saved: {e}"), &format!("Nothing saved: {kind}"));
                return Ok(rep);
            }
        };
        // Highlights files whose base was kept (the game's version no longer takes the
        // edits) are never written: that would put the old base back over the game's.
        // Each file's edits stand alone, so the others are written, but for a file a
        // marker was moved to or from a kept one (written, it would be in both places).
        // None is while the folder can't be read now: what is on disk is not known.
        let kept = self.highlights_kept();
        let held = self.hl_edits.with_moves_across(&kept.iter().cloned().collect());
        let unreadable = self.hl_unreadable.as_ref().filter(|_| !self.hl_edits.is_empty());
        let highlights: Vec<(RelName, Vec<u8>)> = match unreadable {
            Some(_) => Vec::new(),
            None => self.highlight_files().into_iter().filter(|(n, _)| !held.contains(bare(n))).collect(),
        };
        let mut rep = if files.is_empty() && highlights.is_empty() { Report::default() } else { save_profile(fs, l, &self.source, &files, &highlights, now, &self.versions)? };
        if let Some(why) = unreadable {
            rep.fail(format!("Highlights not saved: Highlights can't be read now ({why}), so your changes to them stay unsaved"));
        } else if !kept.is_empty() {
            let since = if kept.len() == 1 { "it since it was read, and your changes can't be put on its version" } else { "them since they were read, and your changes can't be put on their versions" };
            rep.fail(format!("Not saved: {}: the game changed {since}", kept.join(", ")));
            let with: Vec<&str> = held.iter().map(String::as_str).filter(|f| !kept.iter().any(|k| k == f)).collect();
            if !with.is_empty() {
                rep.fail(format!("Not saved with it: {}: a marker was moved between them", with.join(", ")));
            }
        }
        for kind in FileKind::ALL {
            let name = kind.file_name();
            let text = if files.iter().any(|(k, _)| *k == kind) {
                // Its own line came from the write (a file missing on disk too).
                continue;
            } else if let Some(reason) = self.locked_reason(kind) {
                format!("Left as is (not understood): {name}: {reason}")
            } else if let Some(v) = self.read_only(kind) {
                format!("Left as is (read only): {name} is version {v}")
            } else if !self.original.contains_key(&kind) {
                format!("Missing, not written: {name}")
            } else {
                format!("Unchanged: {name}")
            };
            rep.ok(text);
        }
        Ok(rep)
    }
}

/// The Highlights edits the Highlights screen makes, and what a save writes of them.
impl Session {
    /// Whether the Highlights can be edited, folder-wide: not when the folder couldn't be
    /// read (why, for the user). A file of it may still refuse an edit (see `tag_all`).
    pub fn highlights_editable(&self) -> Result<(), String> {
        match &*self.hl_read {
            HighlightsRead::Unreadable(why) => Err(format!("Highlights can't be changed: {why}")),
            HighlightsRead::Read(_) => Ok(()),
        }
    }

    /// Tags every NPC named `name` with `options` (the menu's option slots in order, up to
    /// [`osrs_formats::TAG_SLOTS`]), as Tag-all does in the game: one undoable edit,
    /// counted in NPC highlights, with an Undo toast (`Tagged "Banker"`). `Ok(false)`, and
    /// nothing changes, when it is tagged
    /// already (the same name and padded options). Refused, with why for the user, when
    /// the Highlights or `groups_hl.json` can't be edited or the name or an option can't
    /// be stored.
    pub fn tag_all(&mut self, name: &str, options: &[impl AsRef<str>]) -> Result<bool, String> {
        self.highlights_editable()?;
        let Some(line) = osrs_formats::tag_line(name, options) else {
            return Err(format!("\"{name}\" can't be tagged: a name or option has a | or a control character, or there are more than {} options", osrs_formats::TAG_SLOTS));
        };
        if self.shown_highlights().is_some_and(|h| h.tags.iter().any(|t| osrs_formats::same_tag(t, name, options))) {
            return Ok(false);
        }
        let snack = format!("Tagged \"{}\"", osrs_formats::strip_markup(name));
        self.edit_highlights(Area::NpcHighlights, Some(snack), |e| e.add(LineEdit { file: HL_TAGS.into(), line }, None))
    }

    /// Takes off the tag whose key (`TagAll::key`) is `key`: one undoable edit, counted in
    /// NPC highlights, with an Undo toast (`Untagged "Banker"`). `Ok(false)` when no tag
    /// shown has that key.
    pub fn untag(&mut self, key: &str) -> Result<bool, String> {
        self.highlights_editable()?;
        let Some(t) = self.shown_highlights().and_then(|h| h.tags.iter().find(|t| t.key == key).cloned()) else { return Ok(false) };
        let snack = format!("Untagged \"{}\"", osrs_formats::strip_markup(&t.name));
        self.edit_highlights(Area::NpcHighlights, Some(snack), |e| {
            e.remove(LineEdit { file: HL_TAGS.into(), line: t.line });
        })
    }

    /// Marks world tile `(x, y)` on floor `plane`: one undoable edit, counted in Tile
    /// markers, with an Undo toast (`Marked tile 3095, 3241`). `Ok(false)` when that tile is marked on that floor already. Refused off the
    /// map, and when the Highlights or the tile's region file can't be edited.
    pub fn mark_tile(&mut self, x: i32, y: i32, plane: u8) -> Result<bool, String> {
        self.highlights_editable()?;
        let Some(e) = osrs_formats::tile_edit(x, y, plane) else { return Err(format!("{x}, {y} is off the map: it can't be marked")) };
        if self.marked_at(x, y, plane) {
            return Ok(false);
        }
        let snack = format!("Marked tile {x}, {y}");
        self.edit_highlights(Area::TileMarkers, Some(snack), |edits| edits.add(e, None))
    }

    /// Takes off the marker whose key (`TileMarker::key`) is `key`: one undoable edit,
    /// counted in Tile markers, with an Undo toast (`Removed tile 2934, 3282`). `Ok(false)`
    /// when no marker shown has that key.
    pub fn unmark(&mut self, key: &str) -> Result<bool, String> {
        self.highlights_editable()?;
        let Some((at, m)) = self.marker_edit(key) else { return Ok(false) };
        let snack = format!("Removed tile {}, {}", m.x, m.y);
        self.edit_highlights(Area::TileMarkers, Some(snack), |e| {
            e.remove(at);
        })
    }

    /// Moves the marker whose key is `key` to world tile `(x, y)` on floor `plane`: one
    /// undoable edit and one change (in Tile markers), its old line removed and the new one
    /// added, with an Undo toast (`Moved tile 2934, 3282 to 2936, 3284`). `Ok(false)` when no marker shown has that key, or the tile is the marker's
    /// own or marked already on that floor. Refused as [`Self::mark_tile`] is.
    pub fn move_marker(&mut self, key: &str, x: i32, y: i32, plane: u8) -> Result<bool, String> {
        self.highlights_editable()?;
        let Some((from, m)) = self.marker_edit(key) else { return Ok(false) };
        let Some(to) = osrs_formats::tile_edit(x, y, plane) else { return Err(format!("{x}, {y} is off the map: a marker can't go there")) };
        if self.marked_at(x, y, plane) {
            return Ok(false);
        }
        let snack = format!("Moved tile {}, {} to {x}, {y}", m.x, m.y);
        self.edit_highlights(Area::TileMarkers, Some(snack), |e| {
            // A marker added and moved again was moved from where it first was.
            let origin = e.remove(from.clone()).unwrap_or(from);
            e.add(to, Some(origin));
        })
    }

    /// The Highlights files the edits change, with their new bytes, by the names the
    /// carrying code gives them (`Highlights/<file>`): what a save writes. None unedited.
    pub fn highlight_files(&self) -> Vec<(RelName, Vec<u8>)> {
        self.hl_state().changed.iter().filter_map(|(f, d)| Some((hl_rel(f)?, d.clone()))).collect()
    }

    /// The Highlights shown, when the folder could be read.
    fn shown_highlights(&self) -> Option<&Highlights> {
        match &*self.hl_state().read {
            HighlightsRead::Read(h) => Some(h),
            HighlightsRead::Unreadable(_) => None,
        }
    }

    /// Whether a marker shown is on world tile `(x, y)` on floor `plane`.
    fn marked_at(&self, x: i32, y: i32, plane: u8) -> bool {
        self.shown_highlights().is_some_and(|h| h.markers.iter().any(|m| (m.x, m.y, m.plane) == (x, y, plane)))
    }

    /// The line of the marker shown whose key is `key`, and the marker.
    fn marker_edit(&self, key: &str) -> Option<(LineEdit, osrs_formats::TileMarker)> {
        let m = self.shown_highlights()?.markers.iter().find(|m| m.key == key)?.clone();
        let (file, _) = key.split_once('|')?;
        Some((LineEdit { file: file.into(), line: m.line.clone() }, m))
    }

    /// Makes the edit `f` makes to the Highlights edits, in `area`: unless it changes
    /// nothing (`Ok(false)`), or the edited files can't take it (refused with why), it is
    /// one undo step and one change, with `snack` as its Undo toast's text.
    fn edit_highlights(&mut self, area: Area, snack: Option<String>, f: impl FnOnce(&mut HlEdits)) -> Result<bool, String> {
        let mut trial = self.hl_edits.clone();
        f(&mut trial);
        if trial == self.hl_edits {
            return Ok(false);
        }
        hl_apply(&self.hl_base, &trial).map_err(|e| e.to_string())?;
        let was = std::mem::replace(&mut self.hl_edits, trial);
        self.hl_view = OnceLock::new();
        self.step_made(Model::Highlights(was), area, snack);
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    use chrono::NaiveDate;
    use osrs_formats::SwapLine;
    use osrs_sync::{AccountId, MemFs, Place};

    use crate::test_support::{PREFS, SWAPS, SWAPS_ALT};

    /// The session's tests drive the domain commands (the state modules), not the views.
    #[test]
    fn session_tests_do_not_import_ui() {
        let ui = ["crate", "::ui::"].concat();
        assert!(!include_str!("session.rs").contains(&ui), "session.rs names {ui}");
    }

    /// An opened folder (one outside `current/<key>/`, `current/` itself, or an account's
    /// copy) is read and saved under the game's own file names, in that folder.
    #[test]
    fn opened_folder_files_have_the_game_names() {
        let copy = Path::new("/x/bankstander/current").join("u0-1234567890123456789");
        for (dir, sync) in [(Path::new("/elsewhere/stuff"), Some("/s")), (Path::new("/x/bankstander/current"), Some("/s")), (&*copy, None)] {
            let (t, l) = SaveTarget::for_folder(dir, sync.map(Path::new), None).unwrap();
            for k in FileKind::ALL {
                assert_eq!(file_path(&l, &t, k).unwrap(), dir.join(k.file_name()), "{dir:?}");
            }
        }
    }
    const SYNC: &str = "/storage/emulated/0/Documents/bankstander";

    fn now() -> DateTime<Utc> {
        NaiveDate::from_ymd_opt(2026, 12, 2).unwrap().and_hms_opt(20, 15, 0).unwrap().and_utc()
    }

    fn game_file(l: &Layout, k: FileKind) -> String {
        let base = AccountId::fixture(Place::U0).base(l).unwrap().to_string_lossy().replace('\\', "/");
        format!("{base}/{}", k.file_name())
    }

    fn cur_file(k: FileKind) -> String {
        format!("{SYNC}/current/u0-5555555555555555555/{}", k.file_name())
    }

    /// The u0 game folder holding the fixtures, plus `current/u0-<id>/` copies of them.
    fn seeded(prefs: &[u8]) -> (MemFs, Layout) {
        let fs = MemFs::new();
        let l = Layout::android_default();
        for (k, b) in [(FileKind::EntrySwaps, SWAPS), (FileKind::EntrySwapsAlt, SWAPS_ALT), (FileKind::Preferences2, prefs)] {
            fs.put(&game_file(&l, k), b);
            fs.put(&cur_file(k), b);
        }
        (fs, l)
    }

    /// A game file that looks mid-write (cut short) is not a change while the game may be
    /// writing it: nothing is reloaded from it, and the next check reads it again.
    #[test]
    fn changed_on_disk_skips_a_file_that_looks_mid_write() {
        let (fs, l) = seeded(PREFS);
        fs.set_running(true);
        let s = Session::load(&fs, &l, SaveTarget::Game(AccountId::fixture(Place::U0)));
        let swaps = game_file(&l, FileKind::EntrySwaps);
        let cut = &SWAPS[..SWAPS.len() - 1];
        assert!(!cut.ends_with(b"\n"));
        fs.put(&swaps, cut);
        let prefs = game_file(&l, FileKind::Preferences2);
        fs.put(&prefs, &PREFS[..PREFS.len() / 2]);
        assert_eq!(s.changed_on_disk(&fs, &l), Vec::<FileKind>::new(), "both look mid-write");
        // Written whole: a change.
        let mut whole = SWAPS.to_vec();
        whole.extend_from_slice(b"Zz new,Drop,Use\n");
        fs.put(&swaps, &whole);
        assert_eq!(s.changed_on_disk(&fs, &l), vec![FileKind::EntrySwaps]);
    }

    /// A swap file that only lacks its final newline (saved by Notepad) is whole once the
    /// game is closed: it is a change, and reloads. One damaged otherwise never is.
    #[test]
    fn changed_on_disk_takes_a_file_without_a_final_newline_with_the_game_closed() {
        let (fs, l) = seeded(PREFS);
        let s = Session::load(&fs, &l, SaveTarget::Game(AccountId::fixture(Place::U0)));
        let mut notepad = SWAPS.to_vec();
        notepad.extend_from_slice(b"Zz new,Drop,Use");
        fs.put(&game_file(&l, FileKind::EntrySwaps), &notepad);
        fs.put(&game_file(&l, FileKind::Preferences2), &PREFS[..PREFS.len() / 2]);
        assert_eq!(s.changed_on_disk(&fs, &l), vec![FileKind::EntrySwaps]);
    }

    /// A file with edits is another matter: any difference from what was read, mid-write
    /// or not, is a change (Save then asks before writing over it).
    #[test]
    fn changed_on_disk_counts_a_mid_write_file_that_has_edits() {
        let (fs, l) = seeded(PREFS);
        fs.set_running(true);
        let mut s = Session::load(&fs, &l, SaveTarget::Game(AccountId::fixture(Place::U0)));
        edit_ground(&mut s, "Zz mine");
        fs.put(&game_file(&l, FileKind::Preferences2), &PREFS[..PREFS.len() / 2]);
        fs.put(&game_file(&l, FileKind::EntrySwaps), &SWAPS[..SWAPS.len() - 1]);
        assert_eq!(s.changed_on_disk(&fs, &l), vec![FileKind::Preferences2], "the edited one counts; the other is skipped");
    }

    fn new_line() -> SwapLine {
        SwapLine::from_csv("Zz test item,Drop,Use")
    }

    #[test]
    fn unparseable_prefs_is_locked_and_never_saved() {
        let (fs, l) = seeded(b"\x06\x00\x00rest of an unknown file");
        let mut s = Session::load(&fs, &l, SaveTarget::Game(AccountId::fixture(Place::U0)));
        match &s.prefs {
            Parsed::Locked(reason) => assert!(reason.contains("version"), "{reason}"),
            other => panic!("expected Locked, got {other:?}"),
        }
        assert!(matches!(s.swaps, Parsed::Ok(_)));
        assert_eq!(s.original[&FileKind::Preferences2], b"\x06\x00\x00rest of an unknown file");
        s.swaps_mut().unwrap().upsert(new_line());
        let files = s.encode().unwrap();
        assert_eq!(files.iter().map(|(k, _)| *k).collect::<Vec<_>>(), vec![FileKind::EntrySwaps]);
        assert_eq!(s.dirty(), vec![osrs_sync::Kind::File(FileKind::EntrySwaps)]);
        let rep = s.save(&fs, &l, now()).unwrap();
        assert_eq!(rep.failures, 0, "{:?}", rep.lines);
        assert_eq!(fs.get(&game_file(&l, FileKind::Preferences2)).unwrap(), b"\x06\x00\x00rest of an unknown file");
    }

    #[test]
    fn untouched_session_is_not_dirty() {
        let (fs, l) = seeded(PREFS);
        let s = Session::load(&fs, &l, SaveTarget::Game(AccountId::fixture(Place::U0)));
        assert!(matches!(s.prefs, Parsed::Ok(_)));
        assert!(matches!(s.swaps_alt, Parsed::Ok(_)));
        assert_eq!(s.original.len(), 3);
        assert!(s.dirty().is_empty(), "{:?}", s.dirty());
        assert!(s.encode().unwrap().is_empty());
        // Saving an untouched session writes nothing and says so.
        let before: Vec<_> = fs.paths();
        let rep = s.save(&fs, &l, now()).unwrap();
        assert_eq!(fs.paths(), before);
        assert_eq!(rep.failures, 0);
        assert!(rep.lines.iter().any(|x| x.text == "Unchanged: entryswaps.dat"), "{:?}", rep.lines);
    }

    /// The u0 game folder's `Highlights/<name>`.
    fn game_highlight(l: &Layout, name: &str) -> String {
        game_file(l, FileKind::EntrySwaps).replace("entryswaps.dat", &format!("Highlights/{name}"))
    }

    /// A workspace reads the Highlights folder beside its three files, the game's and an
    /// opened folder's alike: the names the model sees are the folder's own.
    #[test]
    fn workspace_reads_highlights_beside_files() {
        let (fs, l) = seeded(PREFS);
        fs.put(&game_highlight(&l, "groups_hl.json"), br#"{"6":["2|Banker|Talk-to||Bank|Collect||||||"]}"#);
        fs.put(&game_highlight(&l, "50_50_thl.json"), br#"{"6":["1,3,5"]}"#);
        fs.put(&format!("{SYNC}/current/u0-5555555555555555555/Highlights/51_50_thl.json"), br#"{"6":["0,2,2","0,4,4"]}"#);
        let w = Workspace::load(&fs, l.clone(), SaveTarget::Game(AccountId::fixture(Place::U0)));
        let HighlightsRead::Read(h) = &*w.session.highlights() else { panic!("{:?}", w.session.highlights()) };
        assert_eq!(h.tags.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["Banker"]);
        assert_eq!(h.markers.iter().map(|m| (m.x, m.y, m.plane)).collect::<Vec<_>>(), [(3203, 3205, 1)]);
        assert!(h.kept.is_empty(), "every file known by its own name: {:?}", h.kept);
        assert!(w.session.read_any() && w.session.dirty().is_empty(), "the three files read as before");
        let (t, fl) = SaveTarget::for_folder(Path::new(&format!("{SYNC}/current/u0-5555555555555555555")), Some(Path::new(SYNC)), None).unwrap();
        let w = Workspace::load(&fs, fl, t);
        let HighlightsRead::Read(h) = &*w.session.highlights() else { panic!("{:?}", w.session.highlights()) };
        assert_eq!((h.tags.len(), h.markers.len()), (0, 2), "the folder's own");
    }

    /// No `Highlights/` (an older game, or none made yet) reads as none, not as a failure.
    #[test]
    fn missing_folder_reads_empty() {
        let (fs, l) = seeded(PREFS);
        let w = Workspace::load(&fs, l.clone(), SaveTarget::Game(AccountId::fixture(Place::U0)));
        assert_eq!(*w.session.highlights(), HighlightsRead::Read(osrs_formats::Highlights::default()));
        assert_eq!(read_highlights(&fs, &l, &SaveTarget::Game(AccountId::fixture(Place::U0))).0, HighlightsRead::Read(osrs_formats::Highlights::default()));
        // A game target this device has no folder for (the PC client's, on the phone).
        let pc = SaveTarget::Game(AccountId::new(Place::Pc, "1"));
        assert_eq!(read_highlights(&fs, &l, &pc).0, HighlightsRead::Read(osrs_formats::Highlights::default()));
    }

    /// A `Highlights/` that can't be listed is unreadable, with why, never "none"; and it
    /// never stops the account's three files from loading.
    #[test]
    fn unlistable_folder_is_unreadable_never_empty() {
        let (fs, l) = seeded(PREFS);
        fs.put(&game_highlight(&l, "groups_hl.json"), br#"{"6":[]}"#);
        fs.fail_reads_under(game_highlight(&l, "").trim_end_matches('/'));
        let w = Workspace::load(&fs, l, SaveTarget::Game(AccountId::fixture(Place::U0)));
        let HighlightsRead::Unreadable(why) = &*w.session.highlights() else { panic!("read as {:?}", w.session.highlights()) };
        assert_eq!(why, "its folder can't be listed. The log has the details.", "no path: the log has it");
        for k in FileKind::ALL {
            assert!(w.session.original(k).is_some(), "{k:?} loaded");
        }
        assert!(w.session.locked_reason(FileKind::Preferences2).is_none());
    }

    /// A listed Highlights file gone by its read (the listing itself succeeds; the game
    /// deletes and makes its files anew as it runs) is none of the folder as read, as if
    /// not listed: the read is of a moment. The others are read; nothing is unreadable.
    #[test]
    fn gone_file_is_absent() {
        let (fs, l) = seeded(PREFS);
        fs.put(&game_highlight(&l, "groups_hl.json"), br#"{"6":[]}"#);
        fs.put(&game_highlight(&l, "50_50_thl.json"), br#"{"6":["0,1,1"]}"#);
        fs.vanish_on_read(&game_highlight(&l, "groups_hl.json"));
        let w = Workspace::load(&fs, l.clone(), SaveTarget::Game(AccountId::fixture(Place::U0)));
        let HighlightsRead::Read(h) = &*w.session.highlights() else { panic!("read as {:?}", w.session.highlights()) };
        assert_eq!(h.markers.len(), 1, "the other file read");
        let names: Vec<String> = w.session.highlights_base_files().keys().map(|n| n.to_string()).collect();
        assert_eq!(names, ["Highlights/50_50_thl.json"], "the gone file none of it");
        assert_eq!(w.session.highlights_editable(), Ok(()));
        assert!(FileKind::ALL.into_iter().all(|k| w.session.original(k).is_some()), "the three files loaded");
    }

    /// A file the edits are in, gone by its read: the edits rebase as on a file the game
    /// deleted (they stay, shown over the folder as read), and once it reads again they go
    /// over it with the game's lines: nothing lost. (A save writes only over what its own
    /// check read, with the game closed: a file gone then is gone.)
    #[test]
    fn gone_edited_file_rebases_as_gone() {
        let (fs, l, mut s) = hl_session(&[("groups_hl.json", hl_file(&[ELF])), ("50_50_thl.json", hl_file(&["1,3,5"]))]);
        assert_eq!(s.mark_tile(3210, 3205, 0), Ok(true));
        let both = written_lines(&s, "50_50_thl.json").unwrap();
        assert_eq!(both.len(), 2);
        fs.vanish_on_read(&game_highlight(&l, "50_50_thl.json"));
        rebase_from(&mut s, &fs, &l);
        assert_eq!((s.highlights_editable(), s.changes()), (Ok(()), 1), "the edit stays");
        assert_eq!(marked(&s), [(3210, 3205, 0)], "over the folder as read");
        assert!(s.highlights_kept().is_empty());
        fs.clear_failures();
        rebase_from(&mut s, &fs, &l);
        assert_eq!(written_lines(&s, "50_50_thl.json").unwrap(), both, "over the game's again: nothing lost");
        assert_eq!(s.changes(), 1);
    }

    /// A Highlights file whose read was torn (the game writing it) is said plainly, by
    /// its name alone; another file's failure says the log has why.
    #[test]
    fn torn_file_is_said_plainly() {
        let (fs, l) = seeded(PREFS);
        fs.put(&game_highlight(&l, "groups_hl.json"), br#"{"6":[]}"#);
        fs.put(&game_highlight(&l, "46_51_thl.json"), br#"{"6":["0,1,1"]}"#);
        fs.tear_reads(&game_highlight(&l, "46_51_thl.json"), 1);
        let w = Workspace::load(&fs, l.clone(), SaveTarget::Game(AccountId::fixture(Place::U0)));
        let HighlightsRead::Unreadable(why) = &*w.session.highlights() else { panic!("read as {:?}", w.session.highlights()) };
        assert_eq!(why, "46_51_thl.json changed while it was being read. The game may be writing it.");
        let w = Workspace::load(&fs, l.clone(), SaveTarget::Game(AccountId::fixture(Place::U0)));
        assert!(matches!(&*w.session.highlights(), HighlightsRead::Read(_)), "read whole the next time");
        let failed = osrs_sync::SetFileError { name: osrs_sync::RelName::new("Highlights/46_51_thl.json").unwrap(), error: std::io::Error::other("su: denied") };
        assert_eq!(unreadable_why(&std::io::Error::other(failed)), "reading 46_51_thl.json failed. The log has the details.");
        // A file too large to read (over 16 MiB, on the phone) says what to do.
        let big = std::io::Error::new(std::io::ErrorKind::FileTooLarge, "it is too large to read (20000000 bytes; the most is 16 MiB)");
        let big = osrs_sync::SetFileError { name: osrs_sync::RelName::new("Highlights/46_51_thl.json").unwrap(), error: big };
        assert_eq!(unreadable_why(&std::io::Error::other(big)), "46_51_thl.json is too large to read (over 16 MiB). Move it out of the folder.");
    }

    #[test]
    fn missing_file_is_missing() {
        let fs = MemFs::new();
        let l = Layout::android_default();
        fs.put(&game_file(&l, FileKind::EntrySwaps), SWAPS);
        let s = Session::load(&fs, &l, SaveTarget::Game(AccountId::fixture(Place::U0)));
        assert!(matches!(s.swaps, Parsed::Ok(_)));
        assert_eq!(s.swaps_alt, Parsed::Missing);
        assert_eq!(s.prefs, Parsed::Missing);
        assert_eq!(s.original.keys().collect::<Vec<_>>(), vec![&FileKind::EntrySwaps]);
    }

    /// Shift-click swaps started for an account without entryswapsalt.dat: nothing to
    /// save until it has a line; then Save creates the file, and Discard or a reload
    /// takes it back to missing.
    #[test]
    fn started_alt_file_is_clean_until_it_has_a_line() {
        let fs = MemFs::new();
        let l = Layout::android_default();
        fs.put(&game_file(&l, FileKind::EntrySwaps), SWAPS);
        let target = SaveTarget::Game(AccountId::fixture(Place::U0));
        let mut s = Session::load(&fs, &l, target.clone());
        let add = |s: &mut Session| {
            s.commit::<SwapFile, ()>(Area::ShiftSwaps, |_, f| {
                f.upsert(new_line());
                Ok(None)
            })
            .unwrap()
        };
        let revision = s.revision();
        assert!(s.start_swaps_alt());
        assert_ne!(s.revision(), revision);
        assert_eq!(s.swaps_alt.ok().unwrap(), &SwapFile { header: SwapFile::VERSION.into(), lines: vec![] });
        assert!(!s.start_swaps_alt(), "only a missing file is started");
        assert!(s.dirty().is_empty(), "{:?}", s.dirty());
        assert!(s.encode().unwrap().is_empty());
        let before = fs.paths();
        let rep = s.save(&fs, &l, now()).unwrap();
        assert_eq!(fs.paths(), before);
        assert!(rep.lines.iter().any(|x| x.text == "Missing, not written: entryswapsalt.dat"), "{:?}", rep.lines);

        assert!(add(&mut s));
        assert_eq!((s.dirty(), s.changes()), (vec![osrs_sync::Kind::File(FileKind::EntrySwapsAlt)], 1));
        assert!(s.undo().is_some());
        assert!(s.dirty().is_empty(), "no line again");
        assert!(add(&mut s));
        let mut discarded = s.clone();
        discarded.discard();
        assert_eq!(discarded.swaps_alt, Parsed::Missing);
        assert!(discarded.dirty().is_empty());
        let mut reloaded = s.clone();
        reloaded.reload_kinds(&fs, &l, &[FileKind::EntrySwapsAlt]);
        assert_eq!(reloaded.swaps_alt, Parsed::Missing);

        // The game makes the file before the save: its lines and the new one merge.
        let mut merged = s.clone();
        assert!(merged.merge_with_disk(FileKind::EntrySwapsAlt, SWAPS_ALT).is_some());
        let lines = parse_sorted(SWAPS_ALT).unwrap().lines.len();
        assert_eq!(merged.swaps_alt.ok().unwrap().lines.len(), lines + 1);

        let expected = s.swaps_alt.ok().unwrap().to_bytes().unwrap();
        let rep = s.save(&fs, &l, now()).unwrap();
        assert_eq!(rep.failures, 0, "{:?}", rep.lines);
        assert_eq!(fs.get(&game_file(&l, FileKind::EntrySwapsAlt)).unwrap(), expected);
    }

    /// Not without an entryswaps.dat in the version the app knows to take the header from.
    #[test]
    fn alt_file_is_not_started_without_a_known_swaps_file() {
        let l = Layout::android_default();
        for swaps in [None, Some(&b"2\nAltar,Pray-at\n"[..])] {
            let fs = MemFs::new();
            if let Some(b) = swaps {
                fs.put(&game_file(&l, FileKind::EntrySwaps), b);
            }
            let mut s = Session::load(&fs, &l, SaveTarget::Game(AccountId::fixture(Place::U0)));
            assert!(!s.start_swaps_alt());
            assert_eq!(s.swaps_alt, Parsed::Missing);
        }
    }

    #[test]
    fn edit_then_save_writes_only_changed_file() {
        let (fs, l) = seeded(PREFS);
        let mut s = Session::load(&fs, &l, SaveTarget::Game(AccountId::fixture(Place::U0)));
        s.swaps_mut().unwrap().upsert(new_line());
        let expected = s.swaps.ok().unwrap().to_bytes().unwrap();
        assert_eq!(s.dirty(), vec![osrs_sync::Kind::File(FileKind::EntrySwaps)]);
        let rep = s.save(&fs, &l, now()).unwrap();
        assert_eq!(rep.failures, 0, "{:?}", rep.lines);
        let texts: Vec<&str> = rep.lines.iter().map(|x| x.text.as_str()).collect();
        assert!(texts.contains(&"edited entryswaps.dat -> u0-5555555555555555555: entryswaps.dat"), "{texts:?}");
        assert!(texts.contains(&"edited entryswaps.dat -> current/u0-5555555555555555555/entryswaps.dat"), "{texts:?}");
        assert!(!texts.iter().any(|t| t.starts_with("edited entryswapsalt") || t.starts_with("edited preferences2")), "{texts:?}");
        assert_eq!(fs.get(&game_file(&l, FileKind::EntrySwaps)).unwrap(), expected);
        assert_eq!(fs.get(&cur_file(FileKind::EntrySwaps)).unwrap(), expected);
        assert_eq!(fs.get(&game_file(&l, FileKind::EntrySwapsAlt)).unwrap(), SWAPS_ALT);
        assert_eq!(fs.get(&game_file(&l, FileKind::Preferences2)).unwrap(), PREFS);
        assert_eq!(fs.get(&cur_file(FileKind::Preferences2)).unwrap(), PREFS);
        // One set: the game's three files (the current/ copy is never backed up), its
        // completion mark and its origin, Save.
        let set = format!("{SYNC}/osrs_backups/u0-5555555555555555555/");
        let mark = |p: &str| p.ends_with(osrs_sync::SET_COMPLETE) || p.rsplit('/').next().is_some_and(|n| n.starts_with(osrs_sync::ORIGIN_PREFIX));
        let backups = fs.paths().iter().filter(|p| p.starts_with(&set) && !mark(p)).count();
        assert_eq!(backups, 3);
        assert_eq!(osrs_sync::list_backups(&fs, &l, &AccountId::fixture(Place::U0)).iter().map(|s| s.origin.clone()).collect::<Vec<_>>(), [Some(osrs_sync::Origin::Save)]);
    }

    #[test]
    fn folder_session_reads_game_names() {
        let fs = MemFs::new();
        let l = Layout::android_default();
        fs.put("/w/stuff/entryswaps.dat", SWAPS);
        fs.put("/w/stuff/preferences2.dat", PREFS);
        // Old flat names are not read.
        fs.put("/w/stuff/entryswapsalt_u10.dat", SWAPS);
        let src = SaveTarget::Folder { dir: "/w/stuff".into(), backup_dir: "/w/osrs_backups/stuff".into() };
        let s = Session::load(&fs, &l, src);
        assert!(matches!(s.swaps, Parsed::Ok(_)));
        assert!(matches!(s.prefs, Parsed::Ok(_)));
        assert_eq!(s.swaps_alt, Parsed::Missing);
    }

    fn crlf_swaps() -> Vec<u8> {
        let text = String::from_utf8(SWAPS.to_vec()).unwrap();
        text.trim_end().replace("\r\n", "\n").replace('\n', "\r\n").into_bytes()
    }

    #[test]
    fn non_canonical_swap_files_load_clean_and_save_unchanged() {
        let crlf = crlf_swaps();
        let no_newline = SWAPS.trim_ascii_end().to_vec();
        for raw in [crlf, no_newline] {
            assert_ne!(raw, SWAPS, "fixture must be non-canonical");
            let (fs, l) = seeded(PREFS);
            fs.put(&game_file(&l, FileKind::EntrySwaps), &raw);
            let mut s = Session::load(&fs, &l, SaveTarget::Game(AccountId::fixture(Place::U0)));
            assert!(s.dirty().is_empty());
            assert!(s.encode().unwrap().is_empty(), "unedited non-canonical file must not be rewritten");
            let before = fs.paths();
            let rep = s.save(&fs, &l, now()).unwrap();
            assert_eq!(fs.paths(), before);
            assert_eq!(fs.get(&game_file(&l, FileKind::EntrySwaps)).unwrap(), raw);
            assert!(rep.lines.iter().any(|x| x.text == "Unchanged: entryswaps.dat"), "{:?}", rep.lines);
            // A real edit is dirty and saved.
            s.swaps_mut().unwrap().upsert(new_line());
            assert_eq!(s.dirty(), vec![osrs_sync::Kind::File(FileKind::EntrySwaps)]);
            let rep = s.save(&fs, &l, now()).unwrap();
            assert_eq!(rep.failures, 0, "{:?}", rep.lines);
            assert_ne!(fs.get(&game_file(&l, FileKind::EntrySwaps)).unwrap(), raw);
        }
    }

    /// Swap files are shown sorted A-Z from load; that order is the baseline, so an
    /// unsorted file is neither dirty nor rewritten until it is edited, then saved sorted.
    #[test]
    fn load_sorted_is_not_dirty() {
        let unsorted = b"1\nZaff,Trade,Talk-to\nbanker,Collect\nApple,Eat\nBanker,Bank\n";
        let (fs, l) = seeded(PREFS);
        fs.put(&game_file(&l, FileKind::EntrySwaps), unsorted);
        fs.put(&game_file(&l, FileKind::EntrySwapsAlt), unsorted);
        let mut s = Session::load(&fs, &l, SaveTarget::Game(AccountId::fixture(Place::U0)));
        let names = |f: &SwapFile| f.lines.iter().map(|l| format!("{},{}", l.name, l.options.join(","))).collect::<Vec<_>>();
        let sorted = ["Apple,Eat", "banker,Collect", "Banker,Bank", "Zaff,Trade,Talk-to"];
        assert_eq!(names(s.swaps().ok().unwrap()), sorted);
        assert_eq!(names(s.swaps_alt().ok().unwrap()), sorted);
        assert!(s.dirty().is_empty(), "{:?}", s.dirty());
        assert!(s.encode().unwrap().is_empty(), "loading alone writes nothing");
        // A line out of place (as a model edit might leave it) is written sorted.
        s.swaps_alt_mut().unwrap().lines.push(SwapLine::from_csv("Aardvark,Pet"));
        let files = s.encode().unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0], (FileKind::EntrySwapsAlt, b"1\nAardvark,Pet\nApple,Eat\nbanker,Collect\nBanker,Bank\nZaff,Trade,Talk-to\n".to_vec()));
    }

    #[test]
    fn discard_reverts_all_dirty_files_and_is_not_dirty() {
        let (fs, l) = seeded(PREFS);
        let mut s = Session::load(&fs, &l, SaveTarget::Game(AccountId::fixture(Place::U0)));
        let (swaps, alt, prefs) = (s.swaps.clone(), s.swaps_alt.clone(), s.prefs.clone());
        s.swaps_mut().unwrap().upsert(new_line());
        s.swaps_alt_mut().unwrap().upsert(new_line());
        s.prefs_mut().unwrap().hidden_ground_items_mut().push("Discard me".into());
        assert_eq!(s.dirty().len(), 3);
        let before = fs.paths();
        s.discard();
        assert!(s.dirty().is_empty(), "{:?}", s.dirty());
        assert_eq!((&s.swaps, &s.swaps_alt, &s.prefs), (&swaps, &alt, &prefs));
        assert!(s.encode().unwrap().is_empty());
        assert_eq!(fs.paths(), before, "nothing is written");
        assert_eq!(fs.get(&game_file(&l, FileKind::EntrySwaps)).unwrap(), SWAPS);
    }

    /// A session that can't be encoded saves nothing, says why in one short line, and
    /// logs it like every other failure.
    #[test]
    fn unencodable_session_saves_nothing_and_logs_it() {
        crate::test_log::init();
        let (fs, l) = seeded(PREFS);
        let mut s = Session::load(&fs, &l, SaveTarget::Game(AccountId::fixture(Place::U0)));
        s.swaps_mut().unwrap().upsert(SwapLine::from_csv("Zz unsaveable,Wield\u{2192}"));
        let before = fs.paths();
        let rep = s.save(&fs, &l, now()).unwrap();
        assert_eq!(fs.paths(), before, "nothing written");
        assert_eq!(rep.failures, 1);
        let line = "Nothing saved: text cannot be written as Windows-1252: \"Wield\u{2192}\"";
        assert_eq!(rep.lines[0].text, line);
        let logged = crate::test_log::lines();
        assert!(logged.iter().any(|l| l == "Nothing saved: text that can't be written as Windows-1252"), "logged");
        assert!(!logged.iter().any(|l| l.contains("Wield")), "without the user's text");
    }

    /// A save's read-back clears the unsaved mark of each file not edited since the
    /// snapshot it wrote; a file edited meanwhile stays unsaved.
    #[test]
    fn adopt_saved_keeps_only_files_edited_since() {
        let (fs, l) = seeded(PREFS);
        let src = SaveTarget::Game(AccountId::fixture(Place::U0));
        let mut s = Session::load(&fs, &l, src.clone());
        s.swaps_mut().unwrap().upsert(new_line());
        s.prefs_mut().unwrap().hidden_ground_items_mut().push("Saved".into());
        let snapshot = s.clone();
        // Edited further while the snapshot is saved: entryswaps only.
        s.swaps_mut().unwrap().upsert(SwapLine::from_csv("Zz later,Eat"));
        assert_eq!(snapshot.save(&fs, &l, now()).unwrap().failures, 0);
        let saved = Session::load(&fs, &l, src);
        s.adopt_saved(&saved, &[]);
        assert_eq!(s.dirty(), vec![osrs_sync::Kind::File(FileKind::EntrySwaps)]);
        assert_eq!(s.encode().unwrap().iter().map(|(k, _)| *k).collect::<Vec<_>>(), vec![FileKind::EntrySwaps]);
        assert!(s.prefs().ok().unwrap().hidden_ground_items().iter().any(|n| n == "Saved"));
    }

    /// A file edited before the save's snapshot and again after it is measured against
    /// the saved bytes: edited back to how it was before the save, it is still written.
    #[test]
    fn adopt_saved_then_edit_back_is_written() {
        let (fs, l) = seeded(PREFS);
        let src = SaveTarget::Game(AccountId::fixture(Place::U0));
        let mut s = Session::load(&fs, &l, src.clone());
        s.prefs_mut().unwrap().hidden_ground_items_mut().push("Saved".into());
        let snapshot = s.clone();
        s.prefs_mut().unwrap().hidden_ground_items_mut().push("Later".into());
        assert_eq!(snapshot.save(&fs, &l, now()).unwrap().failures, 0);
        s.adopt_saved(&Session::load(&fs, &l, src.clone()), &[]);
        assert_eq!(s.dirty(), vec![osrs_sync::Kind::File(FileKind::Preferences2)], "edited since the snapshot");
        // Back to the bytes from before the save.
        let items = s.prefs_mut().unwrap().hidden_ground_items_mut();
        items.retain(|n| n != "Saved" && n != "Later");
        assert_eq!(s.encode().unwrap().iter().map(|(k, _)| *k).collect::<Vec<_>>(), vec![FileKind::Preferences2], "differs from the disk");
        assert_eq!(s.save(&fs, &l, now()).unwrap().failures, 0);
        assert_eq!(fs.get(&game_file(&l, FileKind::Preferences2)).unwrap(), PREFS, "the disk is back too");
    }

    /// A reading where every read failed says nothing about the files.
    #[test]
    fn nothing_read_only_when_every_read_failed() {
        let (fs, l) = seeded(PREFS);
        let src = SaveTarget::Game(AccountId::fixture(Place::U0));
        assert!(!Session::load(&fs, &l, src.clone()).nothing_read());
        let base = AccountId::fixture(Place::U0).base(&l).unwrap().to_string_lossy().replace('\\', "/");
        fs.fail_reads_under(&format!("{base}/entryswaps.dat"));
        assert!(!Session::load(&fs, &l, src.clone()).nothing_read(), "one failed, the others read");
        fs.fail_reads_under(&base);
        assert!(Session::load(&fs, &l, src).nothing_read());
        assert!(!Session::load(&MemFs::new(), &l, SaveTarget::Game(AccountId::fixture(Place::U10))).nothing_read(), "all missing");
    }

    /// A draft's bytes become unsaved edits over the files as read now; bytes that don't
    /// parse are left out.
    #[test]
    fn apply_edits_makes_unsaved_edits() {
        let (fs, l) = seeded(PREFS);
        let src = SaveTarget::Game(AccountId::fixture(Place::U0));
        let mut edited = Session::load(&fs, &l, src.clone());
        edited.swaps_mut().unwrap().upsert(new_line());
        let files = edited.encode().unwrap();
        let mut s = Session::load(&fs, &l, src);
        let bad = s.apply_edits(files.iter().map(|(k, b)| (*k, b.as_slice())).chain([(FileKind::Preferences2, &b"\x06junk"[..])]));
        assert_eq!(bad, vec![FileKind::Preferences2]);
        assert_eq!(s.dirty(), vec![osrs_sync::Kind::File(FileKind::EntrySwaps)]);
        assert_eq!(s.encode().unwrap(), files, "saved as the draft holds them");
    }

    /// Task 3 Minor 3: held edits put in mid-session keep their count when another file's
    /// edit is undone: the undo steps kept carry this session's counts of the applied file.
    #[test]
    fn undo_after_apply_edits_keeps_the_applied_files_count() {
        let (fs, l) = seeded(PREFS);
        let src = SaveTarget::Game(AccountId::fixture(Place::U0));
        let mut held = Session::load(&fs, &l, src.clone());
        held.swaps_mut().unwrap().upsert(new_line());
        let files = held.encode().unwrap();
        let mut s = Session::load(&fs, &l, src);
        crate::test_support::edit_swaps(&mut s, true, |f| {
            f.lines.remove(0);
        });
        assert!(s.apply_edits(files.iter().map(|(k, b)| (*k, b.as_slice()))).is_empty());
        assert_eq!(s.changes_by_area(), vec![(Area::Swaps, 1), (Area::ShiftSwaps, 1)]);
        assert_eq!(s.undo(), Some(osrs_sync::Kind::File(FileKind::EntrySwapsAlt)));
        assert_eq!(s.changes_by_area(), vec![(Area::Swaps, 1)], "the held edit still counts");
        assert_eq!(s.redo(), Some(osrs_sync::Kind::File(FileKind::EntrySwapsAlt)));
        assert_eq!(s.changes_by_area(), vec![(Area::Swaps, 1), (Area::ShiftSwaps, 1)]);
    }

    #[test]
    fn new_revision_alone_is_not_unsaved() {
        let (fs, l) = seeded(PREFS);
        let mut s = Session::load(&fs, &l, SaveTarget::Game(AccountId::fixture(Place::U0)));
        s.bump();
        assert!(s.dirty().is_empty(), "a new revision without a change: nothing unsaved");
        assert!(s.encode().unwrap().is_empty());
    }

    /// Any discovered account, not just the two the app used to know: its game folder
    /// (a save mirrors into its own `current/<key>/` and is refused while the game runs)
    /// and its working copies.
    #[test]
    fn opens_any_account_game_folder_and_copy() {
        let fs = MemFs::new();
        let l = Layout::android_default();
        let alt = AccountId::new(Place::U0, "1234567890123456789");
        let base = alt.base(&l).unwrap().to_string_lossy().replace('\\', "/");
        fs.put(&format!("{base}/entryswaps.dat"), SWAPS);
        let mut s = Session::load(&fs, &l, SaveTarget::Game(alt.clone()));
        assert!(matches!(s.swaps, Parsed::Ok(_)));
        s.swaps_mut().unwrap().upsert(new_line());
        fs.set_running(true);
        assert!(matches!(s.save(&fs, &l, now()), Err(Refused::GameRunning)));
        fs.set_running(false);
        let rep = s.save(&fs, &l, now()).unwrap();
        assert_eq!(rep.failures, 0, "{:?}", rep.lines);
        let copy = format!("{SYNC}/current/u0-1234567890123456789/entryswaps.dat");
        assert_eq!(fs.get(&copy), fs.get(&format!("{base}/entryswaps.dat")));
        assert_eq!(fs.get(&cur_file(FileKind::EntrySwaps)), None, "the main u0 account's copy is untouched");
        let s = Session::load(&fs, &l, SaveTarget::current(&l, &alt));
        assert!(matches!(s.swaps, Parsed::Ok(_)));
        assert_eq!(s.swaps_alt, Parsed::Missing);
    }

    /// Windows spellings (a verbatim `\\?\` prefix, other capitals): elsewhere a `\` is no
    /// separator, so these strings name no folder at all.
    #[test]
    #[cfg(windows)]
    fn pc_folder_opened_with_another_spelling_is_guarded() {
        let fs = MemFs::new();
        let mut l = Layout::android_default();
        l.pc_users = Some(PathBuf::from(r"C:\Nope\Pc\Users"));
        let dir = PathBuf::from(r"\\?\c:\nope\pc\users\123\");
        fs.put(&dir.join("entryswaps.dat").to_string_lossy(), SWAPS);
        let src = SaveTarget::Folder { dir, backup_dir: PathBuf::from("/s/osrs_backups/pc-123") };
        let mut s = Session::load(&fs, &l, src);
        s.swaps_mut().unwrap().upsert(new_line());
        fs.set_running(true);
        assert!(matches!(s.save(&fs, &l, now()), Err(Refused::GameRunning)));
    }

    fn game() -> SaveTarget {
        SaveTarget::Game(AccountId::fixture(Place::U0))
    }

    fn edit_ground(s: &mut Session, name: &str) {
        s.prefs_mut().unwrap().hidden_ground_items_mut().push(name.to_string());
        s.note_edit(Area::GroundItems);
    }

    fn edit_swaps(s: &mut Session, name: &str) {
        s.swaps_mut().unwrap().upsert(SwapLine::from_csv(&format!("{name},Drop,Use")));
        s.note_edit(Area::Swaps);
    }

    #[test]
    fn edit_count_by_area() {
        let (fs, l) = seeded(PREFS);
        let mut s = Session::load(&fs, &l, game());
        assert_eq!(s.changes(), 0);
        edit_swaps(&mut s, "Zz one");
        edit_swaps(&mut s, "Zz two");
        edit_ground(&mut s, "Zz ground");
        assert_eq!(s.changes(), 3);
        assert_eq!(s.changes_by_area(), vec![(Area::Swaps, 2), (Area::GroundItems, 1)]);
        assert_eq!(Area::ShiftSwaps.label(), "Shift-click swaps");
    }

    /// preferences2 holds two areas: one counts only while it differs from the file as
    /// read, so a bank edit taken back by hand isn't "1 change" next to the ground item.
    #[test]
    fn prefs_area_counts_only_when_it_differs() {
        let (fs, l) = seeded(PREFS);
        let mut s = Session::load(&fs, &l, game());
        edit_ground(&mut s, "Zz ground");
        let tag = s.prefs().ok().unwrap().clone();
        s.prefs_mut().unwrap().set(osrs_sync::NAME_KEY, osrs_formats::Value::Str("Zz renamed".into()));
        s.note_edit(Area::BankTags);
        assert_eq!(s.changes_by_area(), vec![(Area::BankTags, 1), (Area::GroundItems, 1)]);
        *s.prefs_mut().unwrap() = tag;
        s.note_edit(Area::BankTags);
        assert_eq!(s.changes_by_area(), vec![(Area::GroundItems, 1)], "the bank tags are as read again");
    }

    /// The message names the offending text and where it is (a tag, a swap, a ground
    /// item), and the character the game can't store.
    #[test]
    fn save_error_names_the_text_and_where() {
        let (fs, l) = seeded(PREFS);
        let mut s = Session::load(&fs, &l, game());
        assert_eq!(s.save_error(), None);
        s.prefs_mut().unwrap().set(osrs_sync::NAME_KEY, osrs_formats::Value::Str("Zz\u{2192}tag".into()));
        s.note_edit(Area::BankTags);
        assert_eq!(
            s.save_error().unwrap(),
            "Can't save: the bank tag \"Zz\u{2192}tag\" has a character the game can't store (\u{2192})"
        );
        let (fs, l) = seeded(PREFS);
        let mut s = Session::load(&fs, &l, game());
        edit_ground(&mut s, "Zz\u{1f600}");
        assert_eq!(
            s.save_error().unwrap(),
            "Can't save: the hidden ground item \"Zz\u{1f600}\" has a character the game can't store (\u{1f600})"
        );
        let (fs, l) = seeded(PREFS);
        let mut s = Session::load(&fs, &l, game());
        s.prefs_mut().unwrap().highlighted_ground_items_mut().push("Zz\u{1f600}".into());
        s.note_edit(Area::GroundItems);
        assert_eq!(
            s.save_error().unwrap(),
            "Can't save: the highlighted ground item \"Zz\u{1f600}\" has a character the game can't store (\u{1f600})"
        );
        let (fs, l) = seeded(PREFS);
        let mut s = Session::load(&fs, &l, game());
        edit_swaps(&mut s, "Zz\u{2192}swap");
        assert_eq!(
            s.save_error().unwrap(),
            "Can't save: the swap \"Zz\u{2192}swap\" has a character the game can't store (\u{2192})"
        );
    }

    /// A parsed file that can't be written back is unsaved only once it was edited: as
    /// read (or only taken for editing) it holds nothing of the user's.
    #[test]
    fn unencodable_file_is_dirty_only_when_edited() {
        let (fs, l) = seeded(PREFS);
        let mut s = Session::load(&fs, &l, game());
        s.swaps_mut().unwrap().lines[0].options[0] = "a,b".into();
        assert!(s.encode().is_err(), "can't be written");
        assert!(s.dirty().is_empty(), "not edited");
        s.note_edit(Area::Swaps);
        assert_eq!(s.dirty(), vec![osrs_sync::Kind::File(FileKind::EntrySwaps)], "edited");
    }

    #[test]
    fn edit_back_to_baseline_counts_zero() {
        let (fs, l) = seeded(PREFS);
        let mut s = Session::load(&fs, &l, game());
        edit_ground(&mut s, "Zz ground");
        assert_eq!(s.changes(), 1);
        s.prefs_mut().unwrap().hidden_ground_items_mut().pop();
        s.note_edit(Area::GroundItems);
        assert_eq!(s.changes(), 0);
        assert!(s.changes_by_area().is_empty());
    }

    #[test]
    fn count_resets_on_discard_and_load() {
        let (fs, l) = seeded(PREFS);
        let mut s = Session::load(&fs, &l, game());
        edit_swaps(&mut s, "Zz one");
        assert_eq!(s.changes(), 1);
        s.discard();
        assert_eq!(s.changes(), 0);
        edit_swaps(&mut s, "Zz one");
        let fresh = Session::load(&fs, &l, game());
        assert_eq!(fresh.changes(), 0);
    }

    /// One per file; preferences2 one per area it differs in.
    #[test]
    fn apply_edits_counts_one_per_file() {
        let (fs, l) = seeded(PREFS);
        let mut e = Session::load(&fs, &l, game());
        edit_swaps(&mut e, "Zz one");
        edit_ground(&mut e, "Zz ground");
        let files = e.encode().unwrap();
        let mut s = Session::load(&fs, &l, game());
        s.apply_edits(files.iter().map(|(k, b)| (*k, b.as_slice())));
        assert_eq!(s.changes_by_area(), vec![(Area::Swaps, 1), (Area::GroundItems, 1)]);
    }

    #[test]
    fn adopt_saved_resets_counts() {
        let (fs, l) = seeded(PREFS);
        let mut s = Session::load(&fs, &l, game());
        edit_swaps(&mut s, "Zz one");
        s.save(&fs, &l, now()).unwrap();
        let back = Session::load(&fs, &l, game());
        s.adopt_saved(&back, &[]);
        assert_eq!(s.changes(), 0);
    }

    #[test]
    fn changed_on_disk_sees_game_writes() {
        let (fs, l) = seeded(PREFS);
        let s = Session::load(&fs, &l, game());
        assert!(s.changed_on_disk(&fs, &l).is_empty());
        fs.put(&game_file(&l, FileKind::Preferences2), b"other bytes");
        assert_eq!(s.changed_on_disk(&fs, &l), vec![FileKind::Preferences2]);
    }

    #[test]
    fn reload_kinds_keeps_other_edits() {
        let (fs, l) = seeded(PREFS);
        let mut s = Session::load(&fs, &l, game());
        edit_swaps(&mut s, "Zz one");
        edit_ground(&mut s, "Zz ground");
        let rev = s.revision();
        let mut p = Prefs::parse(PREFS).unwrap();
        p.hidden_ground_items_mut().push("Zz game wrote".into());
        fs.put(&game_file(&l, FileKind::Preferences2), &p.to_bytes().unwrap());
        s.reload_kinds(&fs, &l, &[FileKind::Preferences2]);
        assert_ne!(s.revision(), rev);
        assert_eq!(s.changes_by_area(), vec![(Area::Swaps, 1)]);
        assert_eq!(s.dirty(), vec![osrs_sync::Kind::File(FileKind::EntrySwaps)]);
        assert!(s.prefs().ok().unwrap().hidden_ground_items().contains(&"Zz game wrote".to_string()));
        assert!(s.changed_on_disk(&fs, &l).is_empty());
    }

    // ---- One notion of "unsaved"; undo (UX step 3, task 1) ---------------------------

    fn bytes(s: &Session, k: FileKind) -> Vec<u8> {
        s.encoded(k).unwrap().unwrap()
    }

    fn hidden(s: &Session) -> Vec<String> {
        s.prefs().ok().unwrap().hidden_ground_items().to_vec()
    }

    /// A ground edit as the Ground screen makes it: undoable, then counted.
    fn undoable_ground(s: &mut Session, name: &str) {
        s.push_undo(FileKind::Preferences2, Area::GroundItems, None);
        edit_ground(s, name);
    }

    /// Edited back by hand, a file is not unsaved: nothing to save, nothing to ask about.
    #[test]
    fn edit_then_revert_by_hand_is_not_dirty() {
        let (fs, l) = seeded(PREFS);
        let mut s = Session::load(&fs, &l, game());
        edit_ground(&mut s, "Zz ground");
        assert_eq!(s.dirty(), vec![osrs_sync::Kind::File(FileKind::Preferences2)]);
        s.prefs_mut().unwrap().hidden_ground_items_mut().pop();
        s.note_edit(Area::GroundItems);
        assert!(s.dirty().is_empty(), "{:?}", s.dirty());
        assert_eq!(s.changes(), 0);
        // Edited back before the disk check: the game's mid-write file is skipped, as for an
        // unedited one.
        fs.put(&game_file(&l, FileKind::Preferences2), &PREFS[..PREFS.len() / 2]);
        assert!(s.changed_on_disk(&fs, &l).is_empty());
    }

    #[test]
    fn undo_restores_the_file_and_count() {
        let (fs, l) = seeded(PREFS);
        let mut s = Session::load(&fs, &l, game());
        let before = bytes(&s, FileKind::Preferences2);
        assert!(!s.can_undo() && s.undo().is_none(), "nothing to undo after a load");
        undoable_ground(&mut s, "Zz one");
        undoable_ground(&mut s, "Zz two");
        assert_eq!(s.changes(), 2);
        assert!(s.can_undo() && !s.can_redo());
        let rev = s.revision();
        assert_eq!(s.undo(), Some(osrs_sync::Kind::File(FileKind::Preferences2)));
        assert_ne!(s.revision(), rev, "views and drafts see the change");
        assert_eq!(s.changes(), 1, "the count as it was");
        assert!(hidden(&s).contains(&"Zz one".to_string()) && !hidden(&s).contains(&"Zz two".to_string()));
        assert!(s.can_redo());
        assert_eq!(s.undo(), Some(osrs_sync::Kind::File(FileKind::Preferences2)));
        assert_eq!(bytes(&s, FileKind::Preferences2), before);
        assert!(s.dirty().is_empty(), "back to the file as opened");
        assert_eq!(s.changes(), 0);
        assert!(!s.can_undo());
        assert_eq!(s.undo(), None);
    }

    /// Every write point pushes an undo step before it writes; undo gives back that file.
    #[test]
    fn undo_each_write_point() {
        use crate::{bank_state as bank, ground_state as ground, swaps_state as swaps};
        let (fs, l) = seeded(PREFS);
        let mut s = Session::load(&fs, &l, game());
        for alt in [false, true] {
            let kind = if alt { FileKind::EntrySwapsAlt } else { FileKind::EntrySwaps };
            let before = bytes(&s, kind);
            swaps::apply_edit(&mut s, alt, &swaps::Edit::Delete(0));
            assert_ne!(bytes(&s, kind), before);
            assert_eq!(s.undo(), Some(Kind::File(kind)), "alt: {alt}");
            assert_eq!(bytes(&s, kind), before, "alt: {alt}");
        }
        let before = bytes(&s, FileKind::Preferences2);
        bank_op(&mut s, bank::Op::RemoveItem(0)).unwrap();
        assert_ne!(bytes(&s, FileKind::Preferences2), before);
        assert_eq!(s.undo(), Some(osrs_sync::Kind::File(FileKind::Preferences2)));
        assert_eq!(bytes(&s, FileKind::Preferences2), before);
        ground::commit(&mut s, &ground::Op::Add(ground::List::Hidden, "Zz hidden".into())).unwrap();
        assert_ne!(bytes(&s, FileKind::Preferences2), before);
        assert_eq!(s.undo(), Some(osrs_sync::Kind::File(FileKind::Preferences2)));
        assert_eq!(bytes(&s, FileKind::Preferences2), before);
        assert!(s.dirty().is_empty() && s.changes() == 0);
    }

    #[test]
    fn redo_after_undo() {
        let (fs, l) = seeded(PREFS);
        let mut s = Session::load(&fs, &l, game());
        undoable_ground(&mut s, "Zz one");
        let after = bytes(&s, FileKind::Preferences2);
        assert!(s.redo().is_none(), "nothing undone yet");
        s.undo();
        let rev = s.revision();
        assert_eq!(s.redo(), Some(osrs_sync::Kind::File(FileKind::Preferences2)));
        assert_ne!(s.revision(), rev);
        assert_eq!(bytes(&s, FileKind::Preferences2), after);
        assert_eq!(s.changes(), 1, "the count from before the undo");
        assert!(!s.can_redo() && s.can_undo());
        s.undo();
        assert!(s.dirty().is_empty());
    }

    #[test]
    fn new_edit_clears_redo() {
        let (fs, l) = seeded(PREFS);
        let mut s = Session::load(&fs, &l, game());
        undoable_ground(&mut s, "Zz one");
        s.undo();
        assert!(s.can_redo());
        undoable_ground(&mut s, "Zz two");
        assert!(!s.can_redo());
        assert_eq!(s.redo(), None);
    }

    #[test]
    fn undo_stack_caps_at_50() {
        let (fs, l) = seeded(PREFS);
        let mut s = Session::load(&fs, &l, game());
        for i in 0..51 {
            undoable_ground(&mut s, &format!("Zz {i}"));
        }
        for i in 0..50 {
            assert!(s.undo().is_some(), "undo {i}");
        }
        assert!(!s.can_undo() && s.undo().is_none(), "the oldest step was dropped");
        assert_eq!(hidden(&s).last().map(String::as_str), Some("Zz 0"), "so the first edit stays");
    }

    /// Undo never reaches back past a load, save, discard or reload.
    #[test]
    fn save_discard_reload_clear_undo() {
        let (fs, l) = seeded(PREFS);
        let both = |s: &Session| s.can_undo() || s.can_redo();
        let mut s = Session::load(&fs, &l, game());
        let dirty_both = |s: &mut Session| {
            undoable_ground(s, "Zz one");
            undoable_ground(s, "Zz two");
            s.undo();
            assert!(s.can_undo() && s.can_redo());
        };
        dirty_both(&mut s);
        s.discard();
        assert!(!both(&s), "discard");
        dirty_both(&mut s);
        s.reload_kinds(&fs, &l, &[FileKind::EntrySwaps]);
        assert!(!both(&s), "reload of any file");
        dirty_both(&mut s);
        assert_eq!(s.save(&fs, &l, now()).unwrap().failures, 0);
        s.adopt_saved(&Session::load(&fs, &l, game()), &[]);
        assert!(!both(&s), "save");
        assert!(!both(&Session::load(&fs, &l, game())), "load");
    }

    /// Removing and reordering offer a snack (an Undo toast) naming the thing; adding
    /// doesn't. Each is taken once.
    #[test]
    fn remove_snack_is_offered() {
        use crate::swaps_state::{apply_edit, Edit};
        let (fs, l) = seeded(PREFS);
        let mut s = Session::load(&fs, &l, game());
        let name = s.swaps().ok().unwrap().lines[0].name.clone();
        apply_edit(&mut s, false, &Edit::Delete(0));
        assert_eq!(s.take_snack(), Some(Snack { text: format!("Removed \"{name}\"") }));
        assert_eq!(s.take_snack(), None, "taken once");
        apply_edit(&mut s, false, &Edit::AddLine { name: "Zz new".into(), options: vec!["Drop".into()] });
        assert!(s.can_undo());
        assert_eq!(s.take_snack(), None, "an add has none");
    }

    /// The snack names what went or moved, as the screens show it.
    #[test]
    fn snack_texts_name_the_thing() {
        use crate::swaps_state::{apply_edit, Edit};
        use crate::{bank_state as bank, ground_state as ground};
        let (fs, l) = seeded(PREFS);
        let mut s = Session::load(&fs, &l, game());
        s.swaps_mut().unwrap().lines.insert(0, SwapLine::from_csv("Aa bucket,Fill,Empty,-Drop"));
        let snack = |s: &mut Session, e: Edit| {
            apply_edit(s, false, &e);
            s.take_snack().map(|n| n.text)
        };
        assert_eq!(snack(&mut s, Edit::Dash { line: 0, opt: 0 }).as_deref(), Some("Hid \"Fill\""));
        assert_eq!(snack(&mut s, Edit::Dash { line: 0, opt: 0 }).as_deref(), Some("Showing \"Fill\" again"));
        assert_eq!(snack(&mut s, Edit::Move { line: 0, from: 2, to: 0 }).as_deref(), Some("Moved \"Drop\""));
        assert_eq!(snack(&mut s, Edit::Remove { line: 0, opt: 1 }).as_deref(), Some("\"Fill\" back to the game's order"));
        assert_eq!(snack(&mut s, Edit::Add { line: 0, opt: "Use".into() }), None);
        let st = bank::BankState::from_prefs(s.prefs().ok().unwrap()).unwrap();
        let (tag0, tag1) = (st.tags[0].name.trim_end().to_owned(), st.tags[1].name.trim_end().to_owned());
        let item = st.tags[0].items[0].id;
        let commit = |s: &mut Session, op: bank::Op| {
            let _ = bank_op(s, op);
            s.take_snack().map(|n| n.text)
        };
        assert_eq!(commit(&mut s, bank::Op::Place(0, 7, 9)), Some(format!("Moved \"Item {item}\"")));
        assert_eq!(commit(&mut s, bank::Op::RemoveItem(0)), Some(format!("Removed \"Item {item}\"")));
        assert_eq!(commit(&mut s, bank::Op::MoveTag(1, 0)), Some(format!("Moved \"{tag1}\"")));
        assert_eq!(commit(&mut s, bank::Op::AddTag("Zz tag".into(), 257)), None);
        assert_eq!(commit(&mut s, bank::Op::DeleteTag(1)), Some(format!("Deleted tag \"{tag0}\"")));
        let _ = ground::commit(&mut s, &ground::Op::Add(ground::List::Hidden, "Zz hidden".into()));
        assert_eq!(s.take_snack(), None);
        let i = hidden(&s).iter().position(|n| n == "Zz hidden").unwrap();
        let _ = ground::commit(&mut s, &ground::Op::Remove(ground::List::Hidden, i));
        assert_eq!(s.take_snack().map(|n| n.text).as_deref(), Some("Removed \"Zz hidden\""));
    }

    /// After a save while edited further, a still-unsaved preferences2 is counted by the
    /// areas that really differ from the saved file.
    #[test]
    fn adopt_saved_counts_prefs_by_the_area_that_differs() {
        let (fs, l) = seeded(PREFS);
        let mut s = Session::load(&fs, &l, game());
        edit_ground(&mut s, "Zz saved");
        let snapshot = s.clone();
        edit_ground(&mut s, "Zz later");
        assert_eq!(snapshot.save(&fs, &l, now()).unwrap().failures, 0);
        s.adopt_saved(&Session::load(&fs, &l, game()), &[]);
        assert_eq!(s.changes_by_area(), vec![(Area::GroundItems, 1)]);
    }

    /// A bank tag edit as the Bank screen commits it, on the tags as the prefs hold them
    /// (the first tag open). An item's name is "Item {id}".
    fn bank_op(s: &mut Session, op: crate::bank_state::Op) -> Result<crate::bank_state::BankState, String> {
        let st = crate::bank_state::BankState::from_prefs(s.prefs().ok().unwrap()).unwrap();
        crate::bank_state::commit(s, st, op, &|id| format!("Item {id}")).map_err(|e| e.to_string())
    }

    /// A bank tag edit as the Bank screen makes it (renames the first tag).
    fn edit_bank(s: &mut Session, name: &str) {
        let _ = bank_op(s, crate::bank_state::Op::Rename(0, name.into()));
    }

    /// Each area with changes names what differs from the file as read: tag names (a
    /// renamed tag by both names), swap line names, ground item names; at most five, A-Z,
    /// then "…". An area edited back to how it was read is not listed.
    #[test]
    fn changes_are_named_by_area() {
        let (fs, l) = seeded(PREFS);
        let mut s = Session::load(&fs, &l, game());
        let first = osrs_formats::read_tags(s.prefs().ok().unwrap()).unwrap()[0].name.clone();
        edit_bank(&mut s, "Zz farming");
        for i in (0..7).rev() {
            edit_swaps(&mut s, &format!("Zz {i}"));
        }
        edit_ground(&mut s, "Zz ground");
        let mut tags = vec![first, "Zz farming".to_string()];
        tags.sort_by_key(|n| n.to_lowercase());
        let five: Vec<String> = (0..5).map(|i| format!("Zz {i}")).chain(["…".to_string()]).collect();
        assert_eq!(
            s.changes_named_by_area(),
            vec![(Area::Swaps, 7, five), (Area::BankTags, 1, tags), (Area::GroundItems, 1, vec!["Zz ground".to_string()])]
        );
        // A swap line's options changed: its name, once.
        let mut s = Session::load(&fs, &l, game());
        let line = s.swaps().ok().unwrap().lines[0].clone();
        crate::test_support::edit_swaps(&mut s, false, |f| f.lines[0].options.push("Zz".into()));
        assert_eq!(s.changes_named_by_area(), vec![(Area::Swaps, 1, vec![line.name])]);
        // Edited back: nothing to name.
        crate::test_support::edit_swaps(&mut s, false, |f| {
            f.lines[0].options.pop();
        });
        assert!(s.changes_named_by_area().is_empty());
    }

    #[test]
    fn adopt_saved_counts_prefs_by_bank_tags_when_only_they_differ() {
        let (fs, l) = seeded(PREFS);
        let mut s = Session::load(&fs, &l, game());
        edit_ground(&mut s, "Zz saved");
        let snapshot = s.clone();
        edit_bank(&mut s, "Zz later");
        assert_eq!(snapshot.save(&fs, &l, now()).unwrap().failures, 0);
        s.adopt_saved(&Session::load(&fs, &l, game()), &[]);
        assert_eq!(s.changes_by_area(), vec![(Area::BankTags, 1)]);
    }

    #[test]
    fn adopt_saved_counts_prefs_by_both_areas_when_both_differ() {
        let (fs, l) = seeded(PREFS);
        let mut s = Session::load(&fs, &l, game());
        edit_swaps(&mut s, "Zz saved");
        let snapshot = s.clone();
        edit_bank(&mut s, "Zz later");
        edit_ground(&mut s, "Zz later");
        assert_eq!(snapshot.save(&fs, &l, now()).unwrap().failures, 0);
        s.adopt_saved(&Session::load(&fs, &l, game()), &[]);
        assert_eq!(s.changes_by_area(), vec![(Area::BankTags, 1), (Area::GroundItems, 1)]);
        assert_eq!(s.dirty(), vec![osrs_sync::Kind::File(FileKind::Preferences2)], "the swaps are saved");
    }

    // ---- Keep my changes: a three-way merge with the file on disk -------------------------

    /// The game's preferences2.dat now: `f` applied to what is on disk.
    fn game_changes_prefs(fs: &MemFs, l: &Layout, f: impl FnOnce(&mut Prefs)) -> Vec<u8> {
        let path = game_file(l, FileKind::Preferences2);
        let mut p = Prefs::parse(&fs.get(&path).unwrap()).unwrap();
        f(&mut p);
        let b = p.to_bytes().unwrap();
        fs.put(&path, &b);
        b
    }

    /// An int setting the editor never edits.
    fn other_setting(p: &Prefs) -> u16 {
        p.records.iter().find(|r| matches!(r.value, osrs_formats::Value::Int(_)) && r.key < 0x0565).unwrap().key
    }

    fn tag_names(b: &[u8]) -> Vec<String> {
        osrs_formats::read_tags(&Prefs::parse(b).unwrap()).unwrap().into_iter().map(|t| t.name).collect()
    }

    /// The game changed a setting of its own (and hid an item) while a tag was edited:
    /// the merge is clean, and the saved file has both.
    #[test]
    fn keep_mine_keeps_the_games_other_settings() {
        let (fs, l) = seeded(PREFS);
        let mut s = Session::load(&fs, &l, game());
        edit_bank(&mut s, "Zz mine");
        let key = other_setting(s.prefs().ok().unwrap());
        let theirs = game_changes_prefs(&fs, &l, |p| {
            p.set(key, osrs_formats::Value::Int(424242));
            p.hidden_ground_items_mut().push("From the game".into());
        });
        assert_eq!(s.changed_on_disk(&fs, &l), vec![FileKind::Preferences2]);
        let before = s.revision();
        let m = s.merge_from_disk(&fs, &l, FileKind::Preferences2).expect("merged");
        assert!(m.clean(), "{m:?}");
        assert_ne!(s.revision(), before);
        assert_eq!(s.original[&FileKind::Preferences2], theirs, "what is on disk is the new original");
        assert!(s.changed_on_disk(&fs, &l).is_empty());
        assert_eq!(s.changes_by_area(), vec![(Area::BankTags, 1)], "the edit is still unsaved");
        assert!(!s.can_undo(), "a new reading of the file");
        assert_eq!(s.save(&fs, &l, now()).unwrap().failures, 0);
        let written = fs.get(&game_file(&l, FileKind::Preferences2)).unwrap();
        let p = Prefs::parse(&written).unwrap();
        assert_eq!(p.get(key), Some(&osrs_formats::Value::Int(424242)), "the game's setting");
        assert!(p.hidden_ground_items().iter().any(|n| n == "From the game"), "the game's hidden item");
        assert_eq!(tag_names(&written)[0], "Zz mine", "my edit");
    }

    /// The game added a swap line while another was edited: both are saved.
    #[test]
    fn keep_mine_merges_swap_lines() {
        let (fs, l) = seeded(PREFS);
        let mut s = Session::load(&fs, &l, game());
        edit_swaps(&mut s, "Zz mine");
        s.swaps_mut().unwrap().lines.retain(|x| x.name != "Banker");
        let path = game_file(&l, FileKind::EntrySwaps);
        let mut theirs = fs.get(&path).unwrap();
        theirs.extend_from_slice(b"Zz theirs,Use,Drop\n");
        fs.put(&path, &theirs);
        let m = s.merge_from_disk(&fs, &l, FileKind::EntrySwaps).expect("merged");
        assert!(m.clean(), "{m:?}");
        assert_eq!(s.save(&fs, &l, now()).unwrap().failures, 0);
        let written = SwapFile::parse(&fs.get(&path).unwrap()).unwrap();
        let has = |n: &str| written.lines.iter().any(|x| x.name == n);
        assert!(has("Zz mine") && has("Zz theirs"), "both lines");
        assert!(!has("Banker"), "my removal");
        assert_eq!(written.lines.len(), SwapFile::parse(SWAPS).unwrap().lines.len() + 1);
    }

    /// The same tag changed on both sides: the merge names it, and takes mine of it; the
    /// game's other change stays. A file on disk that doesn't parse can't be merged.
    #[test]
    fn merge_with_disk_names_a_tag_both_changed() {
        let (fs, l) = seeded(PREFS);
        let mut s = Session::load(&fs, &l, game());
        edit_bank(&mut s, "Zz mine");
        let key = other_setting(s.prefs().ok().unwrap());
        game_changes_prefs(&fs, &l, |p| {
            let mut t = osrs_formats::read_tags(p).unwrap();
            t[0].name = "Zz theirs".into();
            osrs_formats::write_tags(p, &t).unwrap();
            p.set(key, osrs_formats::Value::Int(7));
        });
        let mut trial = s.clone();
        let m = trial.merge_from_disk(&fs, &l, FileKind::Preferences2).expect("merged");
        assert_eq!(m.clashes, vec!["bank tag \"Zz mine\" (the game's: \"Zz theirs\")".to_string()]);
        let mine = trial.prefs().ok().unwrap();
        assert_eq!(osrs_formats::read_tags(mine).unwrap()[0].name, "Zz mine");
        assert_eq!(mine.get(key), Some(&osrs_formats::Value::Int(7)));
        // Cut short on disk: no merge, nothing changed.
        let path = game_file(&l, FileKind::Preferences2);
        fs.put(&path, &PREFS[..PREFS.len() / 2]);
        let rev = s.revision();
        assert_eq!(s.merge_from_disk(&fs, &l, FileKind::Preferences2), None);
        assert_eq!(s.revision(), rev);
        assert_eq!(s.original[&FileKind::Preferences2], PREFS);
    }

    /// A fresh account (no hidden items section): hiding an item and showing it again
    /// leaves nothing unsaved.
    #[test]
    fn hide_then_unhide_ground_item_is_clean() {
        let mut fresh = vec![5, 0, 2, 0x00, 0x10, 0, 0, 0, 0, 1, 0x02, 0x34, 2];
        fresh.extend_from_slice(b"Alt\0");
        fresh.extend_from_slice(&[0, 0]);
        let (fs, l) = seeded(&fresh);
        let mut s = Session::load(&fs, &l, game());
        crate::ground_state::add_ground_item(s.prefs_mut().unwrap(), crate::ground_state::List::Hidden, "Bones").unwrap();
        s.note_edit(Area::GroundItems);
        assert_eq!(s.changes(), 1);
        crate::ground_state::remove_ground_item(s.prefs_mut().unwrap(), crate::ground_state::List::Hidden, 0);
        s.note_edit(Area::GroundItems);
        assert!(s.dirty().is_empty(), "{:?}", s.dirty());
        assert_eq!(s.changes(), 0);
        assert!(s.encode().unwrap().is_empty());
        // Hidden again: unsaved, and written with the section.
        crate::ground_state::add_ground_item(s.prefs_mut().unwrap(), crate::ground_state::List::Hidden, "Ashes").unwrap();
        s.note_edit(Area::GroundItems);
        assert_eq!(s.dirty(), vec![osrs_sync::Kind::File(FileKind::Preferences2)]);
        assert_eq!(s.changes_by_area(), vec![(Area::GroundItems, 3)]);
    }

    /// A fresh account (no highlighted items section): highlighting an item and taking
    /// it off again leaves nothing unsaved.
    #[test]
    fn highlight_then_unhighlight_ground_item_is_clean() {
        let mut fresh = vec![5, 0, 2, 0x00, 0x10, 0, 0, 0, 0, 1, 0x02, 0x34, 2];
        fresh.extend_from_slice(b"Alt\0");
        fresh.extend_from_slice(&[0, 0]);
        let (fs, l) = seeded(&fresh);
        let mut s = Session::load(&fs, &l, game());
        crate::ground_state::add_ground_item(s.prefs_mut().unwrap(), crate::ground_state::List::Highlighted, "Bones").unwrap();
        s.note_edit(Area::GroundItems);
        assert_eq!(s.changes_by_area(), vec![(Area::GroundItems, 1)]);
        crate::ground_state::remove_ground_item(s.prefs_mut().unwrap(), crate::ground_state::List::Highlighted, 0);
        s.note_edit(Area::GroundItems);
        assert!(s.dirty().is_empty(), "{:?}", s.dirty());
        assert!(s.encode().unwrap().is_empty());
        // Both lists made and emptied again: still nothing.
        crate::ground_state::add_ground_item(s.prefs_mut().unwrap(), crate::ground_state::List::Hidden, "Ashes").unwrap();
        crate::ground_state::add_ground_item(s.prefs_mut().unwrap(), crate::ground_state::List::Highlighted, "Ashes").unwrap();
        crate::ground_state::remove_ground_item(s.prefs_mut().unwrap(), crate::ground_state::List::Highlighted, 0);
        s.note_edit(Area::GroundItems);
        assert!(s.encode().unwrap().is_empty());
        // Highlighted again: unsaved, and written with the section.
        crate::ground_state::add_ground_item(s.prefs_mut().unwrap(), crate::ground_state::List::Highlighted, "Coins").unwrap();
        s.note_edit(Area::GroundItems);
        let (_, b) = s.encode().unwrap().pop().unwrap();
        assert_eq!(Prefs::parse(&b).unwrap().tail, vec![osrs_formats::TailSection { kind: 4, names: vec!["Coins".into()] }]);
    }

    /// A highlighted item is a Ground items change (not a bank tag one), named on the
    /// change sheet; a name moved between the lists is named once.
    #[test]
    fn highlighted_items_are_ground_item_changes() {
        let (fs, l) = seeded(PREFS);
        let mut s = Session::load(&fs, &l, game());
        crate::ground_state::add_ground_item(s.prefs_mut().unwrap(), crate::ground_state::List::Highlighted, "Zz shiny").unwrap();
        s.note_edit(Area::GroundItems);
        assert_eq!(s.changes_named_by_area(), vec![(Area::GroundItems, 1, vec!["Zz shiny".to_string()])]);
        crate::ground_state::add_ground_item(s.prefs_mut().unwrap(), crate::ground_state::List::Highlighted, "Gold ring").unwrap();
        s.note_edit(Area::GroundItems);
        assert_eq!(s.changes_named_by_area(), vec![(Area::GroundItems, 2, vec!["Gold ring to Highlighted".to_string(), "Zz shiny".to_string()])]);
        assert_eq!(s.areas_unsaved(), vec![Area::GroundItems]);
        // Both taken off, Gold ring hidden again: back on the hidden list, at its end. No
        // name differs, the order does.
        crate::ground_state::remove_ground_item(s.prefs_mut().unwrap(), crate::ground_state::List::Highlighted, 0);
        crate::ground_state::remove_ground_item(s.prefs_mut().unwrap(), crate::ground_state::List::Highlighted, 0);
        crate::ground_state::add_ground_item(s.prefs_mut().unwrap(), crate::ground_state::List::Hidden, "Gold ring").unwrap();
        s.note_edit(Area::GroundItems);
        assert_eq!(s.changes_named_by_area(), vec![(Area::GroundItems, 3, vec!["order changed".to_string()])]);
    }

    /// The game hid a name while it was highlighted here: Keep my changes is asked about,
    /// naming it as a tag both changed is; mine is kept, in one list only.
    #[test]
    fn keep_mine_asks_about_a_name_the_game_put_in_the_other_list() {
        let (fs, l) = seeded(PREFS);
        let mut s = Session::load(&fs, &l, game());
        crate::ground_state::add_ground_item(s.prefs_mut().unwrap(), crate::ground_state::List::Highlighted, "Zz shiny").unwrap();
        s.note_edit(Area::GroundItems);
        game_changes_prefs(&fs, &l, |p| p.hidden_ground_items_mut().push("Zz shiny".into()));
        let m = s.merge_from_disk(&fs, &l, FileKind::Preferences2).expect("merged");
        assert!(!m.clean(), "asked about");
        assert_eq!(m.clashes, vec!["ground item \"Zz shiny\" (you highlighted it; the game hid it)".to_string()]);
        let p = s.prefs().ok().unwrap();
        assert_eq!(p.highlighted_ground_items(), ["Zz shiny".to_string()]);
        assert!(!p.hidden_ground_items().iter().any(|n| n == "Zz shiny"));
    }

    /// A highlighted name hidden is named with where it went.
    #[test]
    fn a_name_moved_to_hidden_says_so() {
        let mut p = Prefs::parse(PREFS).unwrap();
        p.highlighted_ground_items_mut().push("Zz shiny".into());
        let (fs, l) = seeded(&p.to_bytes().unwrap());
        let mut s = Session::load(&fs, &l, game());
        crate::ground_state::add_ground_item(s.prefs_mut().unwrap(), crate::ground_state::List::Hidden, "zz SHINY").unwrap();
        s.note_edit(Area::GroundItems);
        assert_eq!(s.changes_named_by_area(), vec![(Area::GroundItems, 1, vec!["zz SHINY to Hidden".to_string()])]);
    }

    /// The game hid and highlighted items while one was highlighted here: Keep my changes
    /// is clean, and the saved file has all of them.
    #[test]
    fn keep_mine_merges_highlighted_items() {
        let (fs, l) = seeded(PREFS);
        let mut s = Session::load(&fs, &l, game());
        crate::ground_state::add_ground_item(s.prefs_mut().unwrap(), crate::ground_state::List::Highlighted, "Zz mine").unwrap();
        s.note_edit(Area::GroundItems);
        game_changes_prefs(&fs, &l, |p| {
            p.hidden_ground_items_mut().push("Zz hidden by the game".into());
            p.highlighted_ground_items_mut().push("Zz highlighted by the game".into());
        });
        let m = s.merge_from_disk(&fs, &l, FileKind::Preferences2).expect("merged");
        assert!(m.clean(), "{m:?}");
        assert_eq!(s.changes_by_area(), vec![(Area::GroundItems, 1)], "the edit is still unsaved");
        assert_eq!(s.save(&fs, &l, now()).unwrap().failures, 0);
        let p = Prefs::parse(&fs.get(&game_file(&l, FileKind::Preferences2)).unwrap()).unwrap();
        assert_eq!(p.highlighted_ground_items(), ["Zz highlighted by the game", "Zz mine"].map(String::from));
        assert!(p.hidden_ground_items().iter().any(|n| n == "Zz hidden by the game"));
    }

    // ---- One commit path (review fixes, task 2) ---------------------------------------

    /// `commit` is the whole edit: a new revision, an undo step, one count and the snack,
    /// with the model replaced by the edited copy.
    #[test]
    fn commit_is_one_undoable_counted_edit() {
        let (fs, l) = seeded(PREFS);
        let mut s = Session::load(&fs, &l, game());
        let before = s.revision();
        let changed = s.commit(Area::GroundItems, |_, p: &mut Prefs| {
            p.hidden_ground_items_mut().push("Zz committed".into());
            Ok::<_, ()>(Some("Hid \"Zz committed\"".into()))
        });
        assert_eq!(changed, Ok(true));
        assert_ne!(s.revision(), before, "a new revision: a job started before can't replace it");
        assert_eq!(s.changes_by_area(), vec![(Area::GroundItems, 1)]);
        assert_eq!(s.take_snack().map(|x| x.text).as_deref(), Some("Hid \"Zz committed\""));
        assert!(hidden(&s).contains(&"Zz committed".to_string()));
        assert_eq!(s.undo(), Some(osrs_sync::Kind::File(FileKind::Preferences2)));
        assert!(!hidden(&s).contains(&"Zz committed".to_string()), "undo puts back the model as it was");
        assert!(s.dirty().is_empty());
        // The swaps files too, each its own area.
        s.commit(Area::ShiftSwaps, |_, f: &mut SwapFile| {
            f.upsert(SwapLine::from_csv("Zz shift,Drop"));
            Ok::<_, ()>(None)
        })
        .unwrap();
        assert_eq!(s.dirty(), vec![osrs_sync::Kind::File(FileKind::EntrySwapsAlt)]);
        assert_eq!(s.changes_by_area(), vec![(Area::ShiftSwaps, 1)]);
    }

    /// An edit that changes nothing, or is refused, is no edit: same revision, no undo
    /// step, nothing counted, the model untouched.
    #[test]
    fn commit_of_no_change_or_refused_is_no_edit() {
        let (fs, l) = seeded(PREFS);
        let mut s = Session::load(&fs, &l, game());
        let before = s.revision();
        assert_eq!(s.commit(Area::Swaps, |_, _: &mut SwapFile| Ok::<_, ()>(Some("x".into()))), Ok(false));
        let refused = s.commit(Area::Swaps, |_, f: &mut SwapFile| {
            f.upsert(SwapLine::from_csv("Zz refused,Drop"));
            Err("no")
        });
        assert_eq!(refused, Err("no"));
        assert_eq!(s.revision(), before);
        assert!(!s.can_undo());
        assert_eq!(s.changes(), 0);
        assert!(s.take_snack().is_none());
        assert!(s.swaps().ok().unwrap().lines.iter().all(|x| x.name != "Zz refused"));
    }

    /// The edit sees the model as it is (`now`) beside the copy it changes.
    #[test]
    fn commit_shows_the_edit_the_model_as_it_is() {
        let (fs, l) = seeded(PREFS);
        let mut s = Session::load(&fs, &l, game());
        let n = s.swaps().ok().unwrap().lines.len();
        s.commit(Area::Swaps, |now, f: &mut SwapFile| {
            assert_eq!(now.lines.len(), n);
            f.lines.clear();
            assert_eq!(now.lines.len(), n, "the copy is edited, not the model");
            Ok::<_, ()>(None)
        })
        .unwrap();
        assert!(s.swaps().ok().unwrap().lines.is_empty());
    }

    /// A locked file is never edited: the edit isn't even run.
    #[test]
    fn commit_to_a_locked_file_is_no_edit() {
        let (fs, l) = seeded(b"\x06\x00\x00rest of an unknown file");
        let mut s = Session::load(&fs, &l, game());
        let before = s.revision();
        let r = s.commit(Area::BankTags, |_, _: &mut Prefs| -> Result<Option<String>, ()> { panic!("run on a locked file") });
        assert_eq!(r, Ok(false));
        assert_eq!(s.revision(), before);
    }

    /// A snapshot (for a draft) is the session without its undo and redo steps: same
    /// revision, same files and edits, so the draft holds exactly what the user had.
    #[test]
    fn snapshot_leaves_out_undo_steps() {
        let (fs, l) = seeded(PREFS);
        let mut s = Session::load(&fs, &l, game());
        for name in ["Zz a", "Zz b"] {
            s.commit(Area::GroundItems, |_, p: &mut Prefs| {
                p.hidden_ground_items_mut().push(name.into());
                Ok::<_, ()>(None)
            })
            .unwrap();
        }
        s.undo();
        let snap = s.snapshot();
        assert!(!snap.can_undo() && !snap.can_redo());
        assert_eq!(snap.revision(), s.revision());
        assert_eq!(snap.encode().unwrap(), s.encode().unwrap());
        assert_eq!(snap.changes_by_area(), s.changes_by_area());
        assert_eq!(snap.original(FileKind::Preferences2), s.original(FileKind::Preferences2));
        assert!(snap.same_as(&s));
    }

    /// A save that failed part way: the files it wrote are noted as what is on disk, so
    /// the next check doesn't take them for the game's.
    #[test]
    fn note_written_is_what_is_on_disk() {
        let (fs, l) = seeded(PREFS);
        let mut s = Session::load(&fs, &l, game());
        edit_ground(&mut s, "Zz written");
        let bytes = s.encode().unwrap().remove(0).1;
        fs.put(&game_file(&l, FileKind::Preferences2), &bytes);
        assert_eq!(s.changed_on_disk(&fs, &l), vec![FileKind::Preferences2]);
        s.note_written(FileKind::Preferences2, bytes.clone());
        assert_eq!(s.original(FileKind::Preferences2), Some(&bytes[..]));
        assert!(s.changed_on_disk(&fs, &l).is_empty());
    }

    /// A merge is a new reading of that file only: undo steps of the other files stay.
    #[test]
    fn merge_keeps_other_files_undo_steps() {
        let (fs, l) = seeded(PREFS);
        let mut s = Session::load(&fs, &l, game());
        s.push_undo(FileKind::EntrySwaps, Area::Swaps, None);
        edit_swaps(&mut s, "Zz swap");
        s.push_undo(FileKind::Preferences2, Area::GroundItems, None);
        edit_ground(&mut s, "Zz mine");
        game_changes_prefs(&fs, &l, |p| p.hidden_ground_items_mut().push("From the game".into()));
        assert!(s.merge_from_disk(&fs, &l, FileKind::Preferences2).unwrap().clean());
        assert_eq!(s.undo(), Some(osrs_sync::Kind::File(FileKind::EntrySwaps)), "the swaps step stays; the prefs one went");
        assert_eq!(s.undo(), None);
    }

    // ---- Files in a version bankstander doesn't know --------------------------------

    /// The u0 game folder with these files in it (only these).
    fn seeded_with(files: &[(FileKind, &[u8])]) -> (MemFs, Layout) {
        let fs = MemFs::new();
        let l = Layout::android_default();
        for (k, b) in files {
            fs.put(&game_file(&l, *k), b);
        }
        (fs, l)
    }

    /// The prefs fixture as version 6: the same layout, another version byte.
    fn prefs_v6() -> Vec<u8> {
        let mut b = PREFS.to_vec();
        b[0] = 6;
        b
    }

    const SWAPS_V2: &[u8] = b"2\nBanker,Bank,Talk-to\nAltar,Pray-at\n";

    fn accepted(pairs: &[(crate::versions::Format, &str)]) -> crate::versions::Versions {
        let mut a = crate::versions::Versions::default();
        for (f, v) in pairs {
            a.insert(*f, v);
        }
        a
    }

    /// A file in another version that reads cleanly is read, but is read only until its
    /// version is accepted: no edit goes in, nothing is unsaved.
    #[test]
    fn an_unknown_version_is_read_only_until_accepted() {
        use crate::versions::Format;
        let (fs, l) = seeded_with(&[(FileKind::EntrySwaps, SWAPS_V2), (FileKind::Preferences2, &prefs_v6())]);
        let mut s = Session::load(&fs, &l, game());
        assert_eq!(s.swaps().ok().map(|f| f.lines.len()), Some(2), "everything is read");
        assert_eq!(s.read_only(FileKind::EntrySwaps), Some("2".into()));
        assert_eq!(s.read_only(FileKind::Preferences2), Some("6".into()));
        assert_eq!(s.read_only(FileKind::EntrySwapsAlt), None, "missing");
        let before = s.revision();
        let r = s.commit(Area::Swaps, |_, f: &mut SwapFile| -> Result<Option<String>, ()> {
            f.upsert(new_line());
            Ok(None)
        });
        assert_eq!((r, s.revision(), s.dirty()), (Ok(false), before, Vec::new()), "refused, nothing changed");
        s.set_versions(&accepted(&[(Format::Swaps, "2")]));
        assert_eq!(s.read_only(FileKind::EntrySwaps), None);
        assert_eq!(s.read_only(FileKind::Preferences2), Some("6".into()), "per file kind");
        crate::test_support::edit_swaps(&mut s, false, |f| f.upsert(new_line()));
        assert_eq!(s.dirty(), vec![osrs_sync::Kind::File(FileKind::EntrySwaps)]);
        let r = s.commit(Area::GroundItems, |_, p: &mut Prefs| -> Result<Option<String>, ()> {
            p.hidden_ground_items_mut().push("Bones".into());
            Ok(None)
        });
        assert_eq!(r, Ok(false), "preferences2.dat is still read only");
    }

    /// A save keeps each file's own version; a read-only file is left as it is, and its
    /// line says so. A read-only file is never written, even with an edit in its model.
    #[test]
    fn a_save_keeps_the_version_and_leaves_a_read_only_file_alone() {
        use crate::versions::Format;
        let (fs, l) = seeded_with(&[(FileKind::EntrySwaps, SWAPS_V2), (FileKind::Preferences2, &prefs_v6())]);
        let mut s = Session::load(&fs, &l, game());
        s.set_versions(&accepted(&[(Format::Prefs, "6")]));
        crate::test_support::edit_prefs(&mut s, Area::GroundItems, |p| p.hidden_ground_items_mut().push("Bones".into()));
        let rep = s.save(&fs, &l, now()).unwrap();
        assert_eq!(rep.failures, 0, "{:?}", rep.lines);
        let saved = fs.get(&game_file(&l, FileKind::Preferences2)).unwrap();
        assert_eq!(saved[0], 6, "its own version");
        assert_eq!(Prefs::parse_any_version(&saved).unwrap().hidden_ground_items().last().map(String::as_str), Some("Bones"));
        let lines: Vec<String> = rep.lines.iter().map(|l| l.text.clone()).collect();
        assert!(lines.iter().any(|t| t == "Left as is (read only): entryswaps.dat is version 2"), "{lines:#?}");
        // Edited while accepted, then no longer accepted: the edit is not written.
        s.set_versions(&accepted(&[(Format::Swaps, "2")]));
        crate::test_support::edit_swaps(&mut s, false, |f| f.upsert(new_line()));
        s.set_versions(&accepted(&[]));
        assert!(s.encode().unwrap().is_empty());
        s.save(&fs, &l, now()).unwrap();
        assert_eq!(fs.get(&game_file(&l, FileKind::EntrySwaps)).unwrap(), SWAPS_V2);
    }

    /// Another version that doesn't read cleanly stays locked, naming its version.
    #[test]
    fn an_unknown_version_that_does_not_read_cleanly_is_locked() {
        let mut longer = prefs_v6();
        longer.extend_from_slice(&[0, 1]);
        let (fs, l) = seeded_with(&[(FileKind::EntrySwaps, b"2\r\nA,x\r\n"), (FileKind::Preferences2, &longer)]);
        let s = Session::load(&fs, &l, game());
        assert_eq!(s.locked_reason(FileKind::EntrySwaps), Some("unknown file version \"2\""));
        assert_eq!(s.locked_reason(FileKind::Preferences2), Some("unknown file version \"6\""));
    }

    /// Keep my changes merges only when what was read, the edits and the game's file now are
    /// one version; another version on disk is no merge.
    #[test]
    fn a_merge_needs_one_version() {
        use crate::versions::Format;
        let (fs, l) = seeded_with(&[(FileKind::EntrySwaps, SWAPS_V2)]);
        let mut s = Session::load(&fs, &l, game());
        s.set_versions(&accepted(&[(Format::Swaps, "2"), (Format::Swaps, "3")]));
        crate::test_support::edit_swaps(&mut s, false, |f| f.upsert(new_line()));
        assert!(s.clone().merge_with_disk(FileKind::EntrySwaps, b"2\nBanker,Bank,Talk-to\nAltar,Pray-at\nZz game,Use\n").is_some_and(|m| m.clean()));
        assert_eq!(s.clone().merge_with_disk(FileKind::EntrySwaps, b"3\nBanker,Bank,Talk-to\nAltar,Pray-at\n"), None);
        assert_eq!(s.clone().merge_with_disk(FileKind::EntrySwaps, b"1\nBanker,Bank,Talk-to\n"), None);
        assert_eq!(s.version_clash(FileKind::EntrySwaps, b"3\nA,x\n"), Some(("2".into(), "3".into())));
        assert_eq!(s.version_clash(FileKind::EntrySwaps, b"2\nA,x\n"), None);
        // A known version edited, the game's now another.
        let (fs, l) = seeded(PREFS);
        let mut s = Session::load(&fs, &l, game());
        s.set_versions(&accepted(&[(Format::Prefs, "6")]));
        edit_ground(&mut s, "Zz mine");
        assert_eq!(s.clone().merge_with_disk(FileKind::Preferences2, &prefs_v6()), None);
        assert_eq!(s.version_clash(FileKind::Preferences2, &prefs_v6()), Some(("5".into(), "6".into())));
        // A damaged or empty file on disk is no version; "05" is 5.
        assert_eq!(s.version_clash(FileKind::Preferences2, b""), None);
        let (fs, l) = seeded_with(&[(FileKind::EntrySwaps, SWAPS)]);
        let s = Session::load(&fs, &l, game());
        assert_eq!(s.version_clash(FileKind::EntrySwaps, b"\xef\xbb\xbf1\nA,x\n"), None, "a BOM");
        assert_eq!(s.version_clash(FileKind::EntrySwaps, b"01\nA,x\n"), None);
    }

    /// "01" is version 1 (versions compare as numbers): not read only, and a save keeps
    /// the file's own header bytes, also when it merges with a file the game rewrote
    /// as "01".
    #[test]
    fn a_number_written_another_way_is_the_same_version() {
        let (fs, l) = seeded_with(&[(FileKind::EntrySwaps, b"01\nAltar,Pray-at\n")]);
        let mut s = Session::load(&fs, &l, game());
        assert_eq!(s.read_only(FileKind::EntrySwaps), None);
        crate::test_support::edit_swaps(&mut s, false, |f| f.upsert(new_line()));
        let out = s.encode().unwrap();
        assert!(out[0].1.starts_with(b"01\n"), "{:?}", String::from_utf8_lossy(&out[0].1));
        // Edits on "1"; the game's file is "01" now: merged, saved as "01".
        let (fs, l) = seeded_with(&[(FileKind::EntrySwaps, b"1\nAltar,Pray-at\n")]);
        let mut s = Session::load(&fs, &l, game());
        crate::test_support::edit_swaps(&mut s, false, |f| f.upsert(new_line()));
        assert!(s.merge_with_disk(FileKind::EntrySwaps, b"01\nAltar,Pray-at\nBanker,Bank\n").is_some_and(|m| m.clean()));
        let out = s.encode().unwrap();
        assert!(out[0].1.starts_with(b"01\n"), "{:?}", String::from_utf8_lossy(&out[0].1));
    }

    /// An edit refused because its file is read only is noted once, for the screen to
    /// say so; a tap on an edit control of it too (`tried_read_only`).
    #[test]
    fn a_refused_read_only_edit_is_noted() {
        let (fs, l) = seeded_with(&[(FileKind::EntrySwaps, SWAPS_V2)]);
        let mut s = Session::load(&fs, &l, game());
        crate::test_support::edit_swaps(&mut s, false, |f| f.upsert(new_line()));
        assert_eq!(s.take_tried(), Some(FileKind::EntrySwaps));
        assert_eq!(s.take_tried(), None, "once");
        assert!(s.tried_read_only(FileKind::EntrySwaps));
        assert_eq!(s.take_tried(), Some(FileKind::EntrySwaps));
        assert!(!s.tried_read_only(FileKind::Preferences2), "not read only");
        assert_eq!(s.take_tried(), None);
    }

    /// A draft's bytes go in only in the version of the file read now, and never into a
    /// read-only file.
    #[test]
    fn apply_edits_needs_the_same_version_and_an_editable_file() {
        use crate::versions::Format;
        let (fs, l) = seeded(PREFS);
        let mut s = Session::load(&fs, &l, game());
        assert_eq!(s.apply_edits([(FileKind::EntrySwaps, SWAPS_V2)]), vec![FileKind::EntrySwaps], "another version than the file's");
        let (fs, l) = seeded_with(&[(FileKind::EntrySwaps, SWAPS_V2)]);
        let mut s = Session::load(&fs, &l, game());
        let edited = b"2\nBanker,Bank,Talk-to\nAltar,Pray-at\nZz,Use\n";
        assert_eq!(s.apply_edits([(FileKind::EntrySwaps, &edited[..])]), vec![FileKind::EntrySwaps], "read only");
        s.set_versions(&accepted(&[(Format::Swaps, "2")]));
        assert!(s.apply_edits([(FileKind::EntrySwaps, &edited[..])]).is_empty());
        assert_eq!(s.dirty(), vec![osrs_sync::Kind::File(FileKind::EntrySwaps)]);
        // A missing file may take a draft in a version accepted, not in one that isn't.
        assert_eq!(s.apply_edits([(FileKind::EntrySwapsAlt, &b"3\nA,x\n"[..])]), vec![FileKind::EntrySwapsAlt]);
        assert!(s.apply_edits([(FileKind::EntrySwapsAlt, &b"2\nA,x\n"[..])]).is_empty());
    }

    /// What the session lets be edited is what osrs-sync lets be written: a file is
    /// editable (neither read only nor locked) exactly when `Versions::check` passes it.
    #[test]
    fn session_and_sync_agree_on_what_is_editable() {
        use crate::versions::{Format, Versions};
        let mut yes = Versions::default();
        yes.insert(Format::Swaps, "2");
        yes.insert(Format::Prefs, "6");
        let none = Versions::default();
        let prefs = |v: u8, extra: &[u8]| {
            let mut b = PREFS.to_vec();
            b[0] = v;
            b.extend_from_slice(extra);
            b
        };
        let swaps: Vec<(Vec<u8>, &Versions)> = vec![
            (b"1\nAltar,Pray-at\n".to_vec(), &none),
            (b"01\nAltar,Pray-at\n".to_vec(), &none),
            (b"2\nAltar,Pray-at\n".to_vec(), &yes),
            (b"2\nAltar,Pray-at\n".to_vec(), &none),
            (b"3\r\nAltar,Pray-at\r\n".to_vec(), &yes),
        ];
        let prefs_cases: Vec<(Vec<u8>, &Versions)> =
            vec![(prefs(5, &[]), &none), (prefs(6, &[]), &yes), (prefs(6, &[]), &none), (prefs(7, &[0, 1]), &yes)];
        let cases = [FileKind::EntrySwaps, FileKind::EntrySwapsAlt]
            .into_iter()
            .flat_map(|k| swaps.iter().map(move |(b, v)| (k, b.clone(), *v)))
            .chain(prefs_cases.iter().map(|(b, v)| (FileKind::Preferences2, b.clone(), *v)));
        for (k, bytes, versions) in cases {
            let (fs, l) = seeded_with(&[(k, &bytes)]);
            let mut s = Session::load(&fs, &l, game());
            s.set_versions(versions);
            let editable = s.read_only(k).is_none() && s.locked_reason(k).is_none();
            assert_eq!(editable, versions.check(k, &bytes).is_ok(), "{k:?} {:?} {versions:?}", String::from_utf8_lossy(&bytes[..2]));
        }
    }

    /// An empty swap file is locked as empty, not as a version "".
    #[test]
    fn an_empty_swap_file_is_locked_as_empty() {
        let (fs, l) = seeded_with(&[(FileKind::EntrySwaps, b"")]);
        let s = Session::load(&fs, &l, game());
        assert_eq!(s.locked_reason(FileKind::EntrySwaps), Some("it is empty"));
    }

    /// A swap file starting with a byte-order mark is locked as one whose first line is
    /// not a version number, without the mark's mojibake.
    #[test]
    fn a_bom_swap_file_is_locked_as_not_a_version_number() {
        let (fs, l) = seeded_with(&[(FileKind::EntrySwapsAlt, b"\xef\xbb\xbf1\nAltar,Pray-at\n")]);
        let mut s = Session::load(&fs, &l, game());
        for _ in 0..2 {
            let why = s.locked_reason(FileKind::EntrySwapsAlt).expect("locked").to_string();
            assert!(why.contains("its first line is not a version number"), "{why}");
            assert!(!why.contains('\u{ef}'), "{why}");
            // Read again, the same.
            s.reload_kinds(&fs, &l, &[FileKind::EntrySwapsAlt]);
        }
        // A file that only lacks its final newline is read, not locked.
        let (fs, l) = seeded_with(&[(FileKind::EntrySwaps, b"1\nAltar,Pray-at")]);
        assert_eq!(Session::load(&fs, &l, game()).locked_reason(FileKind::EntrySwaps), None);
    }

    /// A file on disk in another version that only lacks its final newline (saved by
    /// hand; the save runs with the game closed) is a clash, never merged with nor
    /// written over.
    #[test]
    fn a_clash_counts_a_file_without_a_final_newline() {
        let (fs, l) = seeded_with(&[(FileKind::EntrySwaps, SWAPS)]);
        let s = Session::load(&fs, &l, game());
        assert_eq!(s.version_clash(FileKind::EntrySwaps, b"2\nAltar,Pray-at"), Some(("1".into(), "2".into())));
        assert_eq!(s.version_clash(FileKind::EntrySwaps, b""), None, "empty is damage");
    }

    /// A session put in place of the one it was checked from (a disk check of its
    /// snapshot) takes over its undo and redo, without the steps of the files read again.
    #[test]
    fn keep_history_from_moves_the_steps_of_unchanged_files() {
        let (fs, l) = seeded(PREFS);
        let mut old = Session::load(&fs, &l, game());
        undoable_ground(&mut old, "Zz one");
        crate::test_support::edit_swaps(&mut old, false, |f| f.upsert(new_line()));
        let mut new = old.snapshot();
        assert!(!new.can_undo(), "a snapshot has no history");
        game_changes_prefs(&fs, &l, |p| p.hidden_ground_items_mut().push("From the game".into()));
        new.reload_kinds(&fs, &l, &[FileKind::Preferences2]);
        new.keep_history_from(&old);
        assert_eq!(new.undo(), Some(osrs_sync::Kind::File(FileKind::EntrySwaps)), "the swaps step came over");
        assert_eq!(new.undo(), None, "the reloaded file's step did not");
        assert_eq!(new.changes(), 0);
        // A fresh read of the same files is another reading: nothing comes over.
        let mut fresh = Session::load(&fs, &l, game());
        fresh.keep_history_from(&old);
        assert!(!fresh.can_undo());
    }

    /// A redo step comes over too, and its counts of the files read again are the new
    /// session's: redone after the check, then edited again, the file read again counts
    /// only the new edit, not the one dropped with its old reading.
    #[test]
    fn keep_history_from_carries_redo_with_the_new_counts() {
        let (fs, l) = seeded(PREFS);
        let mut old = Session::load(&fs, &l, game());
        undoable_ground(&mut old, "Zz one");
        crate::test_support::edit_swaps(&mut old, false, |f| f.upsert(new_line()));
        assert_eq!(old.changes(), 2);
        assert_eq!(old.undo(), Some(osrs_sync::Kind::File(FileKind::EntrySwaps)));
        let mut new = old.snapshot();
        game_changes_prefs(&fs, &l, |p| p.hidden_ground_items_mut().push("From the game".into()));
        new.reload_kinds(&fs, &l, &[FileKind::Preferences2]);
        new.keep_history_from(&old);
        assert!(new.can_redo(), "the swaps redo came over");
        assert_eq!(new.redo(), Some(osrs_sync::Kind::File(FileKind::EntrySwaps)));
        assert_eq!(new.changes(), 1, "the swaps edit is back");
        undoable_ground(&mut new, "Zz two");
        assert_eq!(new.changes(), 2, "one swaps edit and the one new ground edit: {:?}", new.changes_by_area());
        assert_eq!(new.undo(), Some(osrs_sync::Kind::File(FileKind::Preferences2)));
        assert_eq!(new.undo(), Some(osrs_sync::Kind::File(FileKind::EntrySwaps)));
        assert_eq!(new.undo(), None, "the reloaded file's old step did not come over");
        assert_eq!(new.changes(), 0);
    }

    // ---- Highlights edits ----------------------------------------------------------

    const CLERK: &str = "2|Testwick Clerk|Talk-to||Bank|||||||";
    const CLERK_BARE: &str = "2|Testwick Clerk|Talk-to||Bank";
    const ELF: &str = "2|Testmoor Elf|||||||||";

    /// A Highlights file holding `lines` under "6", as the game writes it.
    fn hl_file(lines: &[&str]) -> String {
        serde_json::json!({ "6": lines }).to_string()
    }

    /// The u0 fixtures with `files` in the game folder's `Highlights/`, opened.
    fn hl_session(files: &[(&str, String)]) -> (MemFs, Layout, Session) {
        let (fs, l) = seeded(PREFS);
        for (n, d) in files {
            fs.put(&game_highlight(&l, n), d.as_bytes());
        }
        let s = Session::load(&fs, &l, game());
        (fs, l, s)
    }

    /// `s`'s Highlights read again from `fs` and its edits rebased on them.
    fn rebase_from(s: &mut Session, fs: &MemFs, l: &Layout) -> Vec<String> {
        let (read, files) = read_highlights(fs, l, &s.source);
        s.rebase_highlights(read, files)
    }

    fn shown(s: &Session) -> Highlights {
        match &*s.highlights() {
            HighlightsRead::Read(h) => h.clone(),
            HighlightsRead::Unreadable(why) => panic!("unreadable: {why}"),
        }
    }

    fn tag_lines(s: &Session) -> Vec<String> {
        shown(s).tags.into_iter().map(|t| t.line).collect()
    }

    fn marked(s: &Session) -> Vec<(i32, i32, u8)> {
        shown(s).markers.into_iter().map(|m| (m.x, m.y, m.plane)).collect()
    }

    fn marker_key(s: &Session, x: i32, y: i32) -> String {
        shown(s).markers.into_iter().find(|m| (m.x, m.y) == (x, y)).unwrap().key
    }

    /// The new bytes of Highlights file `name` a save would write, read as its "6" lines
    /// (null, as an emptied region is written, is none).
    fn written_lines(s: &Session, name: &str) -> Option<Vec<String>> {
        let (_, data) = s.highlight_files().into_iter().find(|(n, _)| n.as_str() == format!("Highlights/{name}"))?;
        let v: serde_json::Value = serde_json::from_slice(&data).unwrap();
        if v["6"].is_null() {
            return Some(Vec::new());
        }
        Some(v["6"].as_array().unwrap().iter().map(|l| l.as_str().unwrap().to_string()).collect())
    }

    #[test]
    fn tag_undo_redo_counts() {
        let (_, _, mut s) = hl_session(&[]);
        assert_eq!(s.highlights_editable(), Ok(()));
        let rev = s.revision();
        assert_eq!(s.tag_all("Testwick Clerk", &["Talk-to", "", "Bank"]), Ok(true));
        assert_ne!(s.revision(), rev, "an edit is a new revision");
        assert_eq!(tag_lines(&s), [CLERK]);
        assert_eq!((s.changes(), s.dirty(), s.areas_unsaved()), (1, vec![Kind::Highlights], vec![Area::NpcHighlights]));
        assert_eq!(written_lines(&s, "groups_hl.json").unwrap(), [CLERK], "a new file in the game's shape");
        assert_eq!(s.tag_all("Testwick Clerk", &["Talk-to", "", "Bank", ""]), Ok(false), "tagged already: padded alike");
        assert_eq!(s.changes(), 1);
        assert_eq!(s.undo(), Some(Kind::Highlights));
        assert!(tag_lines(&s).is_empty());
        assert_eq!((s.changes(), s.dirty()), (0, Vec::new()));
        assert!(s.highlight_files().is_empty());
        assert_eq!(s.redo(), Some(Kind::Highlights));
        assert_eq!((tag_lines(&s), s.changes()), (vec![CLERK.to_string()], 1));
        // Undo steps of files and of the Highlights are one stack.
        crate::test_support::edit_swaps(&mut s, false, |f| f.upsert(SwapLine::from_csv("Zz hl,Drop")));
        assert_eq!(s.changes(), 2);
        assert_eq!(s.undo(), Some(Kind::File(FileKind::EntrySwaps)));
        assert_eq!(s.undo(), Some(Kind::Highlights));
        assert_eq!(s.changes(), 0);
    }

    /// Every Highlights edit offers its Undo toast, naming what it did.
    #[test]
    fn highlight_edits_offer_undo_toasts() {
        let (_, _, mut s) = hl_session(&[]);
        let snack = |s: &mut Session| s.take_snack().map(|n| n.text);
        assert_eq!(s.tag_all("Testwick Clerk", &["Talk-to"]), Ok(true));
        assert_eq!(snack(&mut s).as_deref(), Some("Tagged \"Testwick Clerk\""));
        assert_eq!(s.tag_all("Testwick Clerk", &["Talk-to"]), Ok(false));
        assert_eq!(snack(&mut s), None, "nothing done, no toast");
        assert_eq!(s.mark_tile(3203, 3205, 1), Ok(true));
        assert_eq!(snack(&mut s).as_deref(), Some("Marked tile 3203, 3205"));
        let key = shown(&s).markers[0].key.clone();
        assert_eq!(s.move_marker(&key, 3204, 3205, 1), Ok(true));
        assert_eq!(snack(&mut s).as_deref(), Some("Moved tile 3203, 3205 to 3204, 3205"));
    }

    #[test]
    fn edited_back_is_no_change() {
        let (_, _, mut s) = hl_session(&[("groups_hl.json", hl_file(&[CLERK_BARE, ELF])), ("50_50_thl.json", hl_file(&["1,3,5"]))]);
        assert_eq!(s.tag_all("Zz New", &["Attack"]), Ok(true));
        let key = shown(&s).tags.iter().find(|t| t.name == "Zz New").unwrap().key.clone();
        assert_eq!(s.untag(&key), Ok(true));
        assert_eq!((s.changes(), s.dirty()), (0, Vec::new()), "tagged then untagged");
        // A tag as read (its line unpadded), untagged, then tagged again: its own line
        // stays where it was, not a padded one at the end.
        assert_eq!(s.untag(CLERK_BARE), Ok(true));
        assert_eq!(s.areas_unsaved(), [Area::NpcHighlights]);
        assert_eq!(s.tag_all("Testwick Clerk", &["Talk-to", "", "Bank"]), Ok(true));
        assert_eq!((s.changes(), s.dirty()), (0, Vec::new()));
        assert_eq!(tag_lines(&s), [CLERK_BARE, ELF]);
        assert!(s.highlight_files().is_empty());
        assert_eq!(s.mark_tile(3204, 3205, 1), Ok(true));
        assert_eq!(s.unmark(&marker_key(&s, 3204, 3205)), Ok(true));
        assert_eq!(s.unmark(&marker_key(&s, 3203, 3205)), Ok(true));
        assert_eq!(s.mark_tile(3203, 3205, 1), Ok(true));
        assert_eq!((s.changes(), s.dirty(), s.highlight_files()), (0, Vec::new(), Vec::new()), "marked back");
        assert_eq!(s.untag("2|Nobody|||||||||"), Ok(false), "no such tag");
    }

    #[test]
    fn move_is_one_step_one_change() {
        let (_, _, mut s) = hl_session(&[("50_50_thl.json", hl_file(&["1,3,5", "0,9,9"]))]);
        let key = marker_key(&s, 3203, 3205);
        assert_eq!(s.move_marker(&key, 2934, 3282, 0), Ok(true));
        assert_eq!(s.changes(), 1);
        assert_eq!(marked(&s), [(2934, 3282, 0), (3209, 3209, 0)]);
        assert_eq!(written_lines(&s, "45_51_thl.json").unwrap(), ["0,54,18"]);
        assert_eq!(written_lines(&s, "50_50_thl.json").unwrap(), ["0,9,9"]);
        assert_eq!(s.changes_named_by_area(), [(Area::TileMarkers, 1, vec!["Moved 3203, 3205 \u{b7} Floor 1 to 2934, 3282 \u{b7} Ground".to_string()])]);
        // Onto a marked tile, or its own: nothing.
        let moved = marker_key(&s, 2934, 3282);
        assert_eq!(s.move_marker(&moved, 3209, 3209, 0), Ok(false));
        assert_eq!(s.move_marker(&moved, 2934, 3282, 0), Ok(false));
        // Moved on again: still one move from where it was.
        assert_eq!(s.move_marker(&moved, 2935, 3282, 0), Ok(true));
        assert_eq!(s.changes_named_by_area(), [(Area::TileMarkers, 2, vec!["Moved 3203, 3205 \u{b7} Floor 1 to 2935, 3282 \u{b7} Ground".to_string()])]);
        assert_eq!(s.undo(), Some(Kind::Highlights));
        assert_eq!(marked(&s), [(2934, 3282, 0), (3209, 3209, 0)], "one step back");
        assert_eq!(s.undo(), Some(Kind::Highlights));
        assert_eq!((marked(&s), s.changes()), (vec![(3203, 3205, 1), (3209, 3209, 0)], 0));
        // Moved there and back: no change.
        assert_eq!(s.move_marker(&key, 2934, 3282, 0), Ok(true));
        assert_eq!(s.move_marker(&marker_key(&s, 2934, 3282), 3203, 3205, 1), Ok(true));
        assert_eq!((s.changes(), s.dirty(), s.highlight_files()), (0, Vec::new(), Vec::new()));
        assert_eq!(s.move_marker("50_50_thl.json|9,9,9", 1, 1, 0), Ok(false), "no such marker");
    }

    #[test]
    fn discard_drops_highlight_edits() {
        let (_, _, mut s) = hl_session(&[("groups_hl.json", hl_file(&[ELF]))]);
        let before = s.highlights();
        assert_eq!(s.tag_all("Testwick Clerk", &["Talk-to"]), Ok(true));
        assert_eq!(s.untag(ELF), Ok(true));
        edit_swaps(&mut s, "Zz discard");
        s.discard();
        assert_eq!((s.dirty(), s.changes(), s.can_undo()), (Vec::new(), 0, false));
        assert_eq!(*s.highlights(), *before);
        assert!(s.highlight_files().is_empty());
    }

    #[test]
    fn dirty_includes_highlights() {
        let (_, _, mut s) = hl_session(&[]);
        let view = s.highlights();
        assert!(Arc::ptr_eq(&view, &s.highlights()), "the same view until it changes");
        edit_swaps(&mut s, "Zz swap");
        assert!(Arc::ptr_eq(&view, &s.highlights()), "a file's edit leaves the Highlights view as it is");
        assert_eq!(s.mark_tile(2934, 3282, 0), Ok(true));
        assert!(!Arc::ptr_eq(&view, &s.highlights()));
        assert!(Arc::ptr_eq(&s.highlights(), &s.highlights()));
        assert_eq!(s.dirty(), [Kind::File(FileKind::EntrySwaps), Kind::Highlights]);
        assert_eq!(s.areas_unsaved(), [Area::Swaps, Area::TileMarkers]);
        assert_eq!(s.changes_by_area(), [(Area::Swaps, 1), (Area::TileMarkers, 1)]);
        assert_eq!(s.encode().unwrap().len(), 1, "the file edits encode as before");
    }

    #[test]
    fn unreadable_refuses_edits() {
        let (fs, l) = seeded(PREFS);
        fs.put(&game_highlight(&l, "groups_hl.json"), hl_file(&[ELF]).as_bytes());
        fs.fail_reads_under(game_highlight(&l, "").trim_end_matches('/'));
        let mut s = Session::load(&fs, &l, game());
        let why = s.highlights_editable().unwrap_err();
        assert_eq!(why, "Highlights can't be changed: its folder can't be listed. The log has the details.");
        assert_eq!(s.tag_all("Testwick Clerk", &["Talk-to"]), Err(why.clone()));
        assert_eq!(s.mark_tile(2934, 3282, 0), Err(why));
        assert_eq!((s.dirty(), s.changes(), s.can_undo()), (Vec::new(), 0, false));
    }

    #[test]
    fn edit_into_unparsable_file_refused() {
        let (_, _, mut s) = hl_session(&[("groups_hl.json", "{\"6\":[".into()), ("45_51_thl.json", hl_file(&["0,1,1"])), ("50_50_thl.json", "x".repeat(5))]);
        assert_eq!(s.highlights_editable(), Ok(()), "the folder reads");
        let why = s.tag_all("Testwick Clerk", &["Talk-to"]).unwrap_err();
        assert!(why.starts_with("groups_hl.json can't be edited: it couldn't be read"), "{why}");
        let why = s.mark_tile(3203, 3205, 1).unwrap_err();
        assert!(why.starts_with("50_50_thl.json can't be edited"), "{why}");
        assert_eq!((s.dirty(), s.changes(), s.can_undo()), (Vec::new(), 0, false), "nothing made");
        assert_eq!(s.mark_tile(2934, 3282, 0), Ok(true), "another file still takes edits");
        assert!(s.mark_tile(-1, 5, 0).unwrap_err().contains("off the map"));
        assert!(s.tag_all("Zz|bar", &["Talk-to"]).unwrap_err().contains("can't be tagged"));
    }

    #[test]
    fn rebase_keeps_edits_over_game_changes() {
        let (fs, l, mut s) = hl_session(&[("groups_hl.json", hl_file(&[ELF])), ("50_50_thl.json", hl_file(&["1,3,5"]))]);
        assert_eq!(s.tag_all("Testwick Clerk", &["Talk-to", "", "Bank"]), Ok(true));
        assert_eq!(s.unmark(&marker_key(&s, 3203, 3205)), Ok(true));
        let rev = s.revision();
        // The game tags another NPC and marks a tile elsewhere meanwhile.
        fs.put(&game_highlight(&l, "groups_hl.json"), hl_file(&[ELF, "2|Zz Game|Attack||||||||"]).as_bytes());
        fs.put(&game_highlight(&l, "45_51_thl.json"), hl_file(&["0,54,18"]).as_bytes());
        assert!(rebase_from(&mut s, &fs, &l).is_empty());
        assert_eq!(s.revision(), rev, "not an edit");
        assert_eq!(tag_lines(&s), [ELF, "2|Zz Game|Attack||||||||", CLERK]);
        assert_eq!(marked(&s), [(2934, 3282, 0)]);
        assert_eq!(s.changes(), 2);
        assert_eq!(written_lines(&s, "groups_hl.json").unwrap(), [ELF, "2|Zz Game|Attack||||||||", CLERK], "over the game's");
        assert_eq!(written_lines(&s, "45_51_thl.json"), None, "the game's own file isn't written");
        assert!(rebase_from(&mut s, &fs, &l).is_empty(), "read as before: nothing");
        // The game makes one of the same changes: no longer one of the user's.
        fs.put(&game_highlight(&l, "50_50_thl.json"), hl_file(&[]).as_bytes());
        rebase_from(&mut s, &fs, &l);
        assert_eq!((s.changes(), s.areas_unsaved()), (1, vec![Area::NpcHighlights]));
        // A file the edits are in that no longer reads keeps the base it had.
        fs.put(&game_highlight(&l, "groups_hl.json"), b"{");
        assert_eq!(rebase_from(&mut s, &fs, &l), ["groups_hl.json"]);
        assert_eq!(tag_lines(&s), [ELF, "2|Zz Game|Attack||||||||", CLERK], "the edit still shows, over what was read");
        assert_eq!(s.changes(), 1);
        // An unreadable folder with edits: nothing new kept (the file kept stays so).
        fs.fail_reads_under(game_highlight(&l, "").trim_end_matches('/'));
        assert!(rebase_from(&mut s, &fs, &l).is_empty());
        assert_eq!(s.highlights_kept(), ["groups_hl.json"]);
        assert_eq!((s.highlights_editable(), s.changes()), (Ok(()), 1));
    }

    /// A remove and a move out of a file caught missing by a quiet read (the game making
    /// it anew) stay as they are, the move still paired; once the file reads again the
    /// remove takes its line out and the move moves (never a copy), and a save writes
    /// that. While it is missing nothing of it is written.
    #[test]
    fn edits_of_a_file_caught_missing_stay() {
        let (fs, l, mut s) = hl_session(&[("groups_hl.json", hl_file(&[ELF])), ("50_50_thl.json", hl_file(&["1,3,5", "0,9,9"]))]);
        assert_eq!(s.unmark(&marker_key(&s, 3203, 3205)), Ok(true));
        assert_eq!(s.move_marker(&marker_key(&s, 3209, 3209), 2900, 3300, 0), Ok(true));
        assert_eq!(s.hl_edits.moved.len(), 1);
        fs.vanish_on_read(&game_highlight(&l, "50_50_thl.json"));
        rebase_from(&mut s, &fs, &l);
        assert_eq!(s.hl_edits.remove.len(), 2, "both removes stay: {:?}", s.hl_edits);
        assert_eq!(s.hl_edits.moved.len(), 1, "the move still paired");
        assert_eq!(written_lines(&s, "50_50_thl.json"), None, "nothing written of a missing file");
        fs.clear_failures();
        rebase_from(&mut s, &fs, &l);
        assert_eq!(s.hl_edits.moved.len(), 1, "still paired");
        assert_eq!(marked(&s), [(2900, 3300, 0)], "the marker removed stays removed; the moved one moved");
        assert_eq!(written_lines(&s, "50_50_thl.json").unwrap(), Vec::<String>::new());
        assert_eq!(written_lines(&s, "45_51_thl.json").unwrap().len(), 1);
    }

    /// A kept remove of a file missing at the save's check (so not written) and there
    /// again in the save's read-back: the file keeps its lines, and the remove is still
    /// pending for its one line (never every line of the file).
    #[test]
    fn kept_remove_survives_a_save_read_back() {
        let (fs, l, mut s) = hl_session(&[("groups_hl.json", hl_file(&[ELF])), ("50_50_thl.json", hl_file(&["1,3,5", "0,9,9"]))]);
        assert_eq!(s.unmark(&marker_key(&s, 3203, 3205)), Ok(true));
        assert_eq!(s.tag_all("Testwick Clerk", &["Talk-to", "", "Bank"]), Ok(true));
        let remove = s.hl_edits.remove.clone();
        // Missing for the check's read and its one more try; there for the save's own.
        fs.vanish_reads(&game_highlight(&l, "50_50_thl.json"), 2);
        rebase_from(&mut s, &fs, &l);
        assert_eq!(s.hl_edits.remove, remove, "kept while missing");
        let snapshot = s.clone();
        let written = snapshot.highlight_files();
        assert_eq!(written.iter().map(|(n, _)| n.to_string()).collect::<Vec<_>>(), ["Highlights/groups_hl.json"], "the missing file not written");
        let rep = snapshot.save(&fs, &l, now()).unwrap();
        assert_eq!(rep.failures, 0, "{:#?}", rep.lines);
        s.adopt_saved(&Session::load(&fs, &l, game()), &written);
        assert_eq!(fs.get(&game_highlight(&l, "50_50_thl.json")).unwrap(), hl_file(&["1,3,5", "0,9,9"]).as_bytes(), "its lines intact");
        assert_eq!(s.hl_edits.remove, remove, "the remove still pending, for its one line");
        assert_eq!(written_lines(&s, "50_50_thl.json").unwrap(), ["0,9,9"], "the next save takes out that line alone");
        assert!(s.has_edits());
    }

    /// A lone kept remove of a missing file changes no file (nothing to save) but is
    /// edits a draft keeps.
    #[test]
    fn lone_kept_remove_is_kept_by_a_draft() {
        let (fs, l, mut s) = hl_session(&[("50_50_thl.json", hl_file(&["1,3,5"]))]);
        assert_eq!(s.unmark(&marker_key(&s, 3203, 3205)), Ok(true));
        fs.vanish_on_read(&game_highlight(&l, "50_50_thl.json"));
        rebase_from(&mut s, &fs, &l);
        assert!(s.dirty().is_empty(), "nothing to save while it is missing");
        assert!(s.has_edits() && s.highlight_ops().len() == 1, "but kept");
    }

    /// A draft's remove of a file missing as the draft goes in stays, and takes its line
    /// out once the file reads again.
    #[test]
    fn draft_remove_of_a_missing_file_stays() {
        let files = [("groups_hl.json", hl_file(&[ELF])), ("50_50_thl.json", hl_file(&["1,3,5", "0,9,9"]))];
        let (_, _, mut from) = hl_session(&files);
        assert_eq!(from.unmark(&marker_key(&from, 3203, 3205)), Ok(true));
        let ops = from.highlight_ops();
        let (fs, l) = seeded(PREFS);
        for (n, d) in &files {
            fs.put(&game_highlight(&l, n), d.as_bytes());
        }
        fs.vanish_on_read(&game_highlight(&l, "50_50_thl.json"));
        let mut s = Session::load(&fs, &l, game());
        assert_eq!(s.apply_highlight_ops(&ops).applied, 1);
        assert_eq!(s.hl_edits.remove.len(), 1, "kept while missing");
        fs.clear_failures();
        rebase_from(&mut s, &fs, &l);
        assert_eq!(written_lines(&s, "50_50_thl.json").unwrap(), ["0,9,9"]);
    }

    /// The game rewriting a file in another order (as it does on closing) changes nothing:
    /// no edit, nothing to save, and only edited files are written.
    #[test]
    fn reordered_file_is_no_change() {
        let (fs, l, mut s) = hl_session(&[("groups_hl.json", hl_file(&[ELF, CLERK])), ("50_50_thl.json", hl_file(&["1,3,5", "0,9,9"]))]);
        fs.put(&game_highlight(&l, "groups_hl.json"), hl_file(&[CLERK, ELF]).as_bytes());
        assert!(rebase_from(&mut s, &fs, &l).is_empty());
        assert_eq!((s.dirty(), s.changes(), s.highlight_files()), (Vec::new(), 0, Vec::new()));
        assert_eq!(s.mark_tile(3210, 3205, 0), Ok(true));
        fs.put(&game_highlight(&l, "groups_hl.json"), hl_file(&[ELF, CLERK]).as_bytes());
        rebase_from(&mut s, &fs, &l);
        assert_eq!(s.changes(), 1);
        assert_eq!(s.highlight_files().into_iter().map(|(n, _)| n.to_string()).collect::<Vec<_>>(), ["Highlights/50_50_thl.json"]);
    }

    #[test]
    fn undo_survives_rebase() {
        let (fs, l, mut s) = hl_session(&[("groups_hl.json", hl_file(&[ELF]))]);
        assert_eq!(s.tag_all("Testwick Clerk", &["Talk-to", "", "Bank"]), Ok(true));
        assert_eq!(s.mark_tile(2934, 3282, 0), Ok(true));
        fs.put(&game_highlight(&l, "groups_hl.json"), hl_file(&[ELF, "2|Zz Game|Attack||||||||"]).as_bytes());
        rebase_from(&mut s, &fs, &l);
        assert_eq!(s.undo(), Some(Kind::Highlights));
        assert_eq!(s.undo(), Some(Kind::Highlights));
        assert_eq!(tag_lines(&s), [ELF, "2|Zz Game|Attack||||||||"], "the game's change stays");
        assert_eq!((s.changes(), marked(&s)), (0, Vec::new()));
        assert_eq!(s.redo(), Some(Kind::Highlights));
        assert_eq!(tag_lines(&s), [ELF, "2|Zz Game|Attack||||||||", CLERK]);
        // A step that no longer applies (its file stopped reading) goes; the others stay.
        assert_eq!(s.undo(), Some(Kind::Highlights));
        fs.put(&game_highlight(&l, "groups_hl.json"), b"{");
        assert!(rebase_from(&mut s, &fs, &l).is_empty(), "no edit in it now");
        assert!(!s.can_redo(), "its redo went");
        assert_eq!(s.mark_tile(2934, 3282, 0), Ok(true));
        assert_eq!(s.undo(), Some(Kind::Highlights));
        assert_eq!(s.undo(), None);
    }

    #[test]
    fn changes_named_tags_with_options_tiles_with_floor() {
        let (_, _, mut s) = hl_session(&[("groups_hl.json", hl_file(&[ELF])), ("50_50_thl.json", hl_file(&["1,3,5", "0,9,9"]))]);
        assert_eq!(s.tag_all("Testwick Clerk", &["Talk-to", "", "Bank"]), Ok(true));
        assert_eq!(s.untag(ELF), Ok(true));
        assert_eq!(s.mark_tile(2934, 3282, 0), Ok(true));
        assert_eq!(s.unmark(&marker_key(&s, 3209, 3209)), Ok(true));
        assert_eq!(s.take_snack().map(|x| x.text), Some("Removed tile 3209, 3209".to_string()));
        assert_eq!(s.move_marker(&marker_key(&s, 3203, 3205), 3204, 3205, 2), Ok(true));
        let named = s.changes_named_by_area();
        let dot = "\u{b7}";
        assert_eq!(
            named,
            [
                (Area::NpcHighlights, 2, vec![format!("Tagged Testwick Clerk {dot} Talk-to {dot} Bank"), "Untagged Testmoor Elf".to_string()]),
                (
                    Area::TileMarkers,
                    3,
                    vec![
                        format!("Marked 2934, 3282 {dot} Ground"),
                        format!("Moved 3203, 3205 {dot} Floor 1 to 3204, 3205 {dot} Floor 2"),
                        format!("Removed 3209, 3209 {dot} Ground"),
                    ]
                ),
            ]
        );
        assert_eq!(s.untag(&shown(&s).tags[0].key), Ok(true));
        assert_eq!(s.take_snack().map(|x| x.text), Some("Untagged \"Testwick Clerk\"".to_string()));
    }

    #[test]
    fn snapshot_and_keep_history_keep_highlight_steps() {
        let (fs, l, mut s) = hl_session(&[]);
        assert_eq!(s.tag_all("Testwick Clerk", &["Talk-to"]), Ok(true));
        let snap = s.snapshot();
        assert_eq!((snap.dirty(), snap.changes(), snap.highlight_files()), (s.dirty(), 1, s.highlight_files()));
        assert!(Arc::ptr_eq(&snap.highlights(), &s.highlights()), "the same view");
        // A disk check's reading of it (its snapshot, the Highlights read again) takes the
        // Highlights steps over.
        let mut new = snap;
        fs.put(&game_highlight(&l, "50_50_thl.json"), hl_file(&["0,1,1"]).as_bytes());
        rebase_from(&mut new, &fs, &l);
        new.keep_history_from(&s);
        assert_eq!(new.undo(), Some(Kind::Highlights));
        assert_eq!((new.changes(), tag_lines(&new), marked(&new)), (0, Vec::new(), vec![(3201, 3201, 0)]));
        assert_eq!(new.redo(), Some(Kind::Highlights));
        assert_eq!(new.changes(), 1);
        // Read anew dropping the edits (a restore of the Highlights): their steps don't
        // come over, the files' do.
        crate::test_support::edit_swaps(&mut s, false, |f| f.upsert(SwapLine::from_csv("Zz kept,Drop")));
        let mut restored = s.snapshot();
        let (read, files) = read_highlights(&fs, &l, &restored.source);
        restored.reload_highlights(read, files);
        restored.keep_history_from(&s);
        assert_eq!((restored.changes(), restored.dirty()), (1, vec![Kind::File(FileKind::EntrySwaps)]));
        assert_eq!(restored.undo(), Some(Kind::File(FileKind::EntrySwaps)));
        assert_eq!(restored.undo(), None, "the Highlights step went with its edits");
    }

    /// A rebase that drops an undo step gives a new revision and drops the snack: an Undo
    /// toast shown before (kept by revision) then undoes nothing, never another edit.
    #[test]
    fn rebase_dropping_a_step_retires_the_undo_toast() {
        let (fs, l, mut s) = hl_session(&[("groups_hl.json", hl_file(&[ELF]))]);
        assert_eq!(s.untag(ELF), Ok(true));
        assert_eq!(s.mark_tile(2934, 3282, 0), Ok(true));
        assert_eq!(s.unmark(&marker_key(&s, 2934, 3282)), Ok(true));
        let toast = s.revision();
        // The game writes the marker's file unreadable: the steps holding the mark go.
        fs.put(&game_highlight(&l, "45_51_thl.json"), b"{");
        assert!(rebase_from(&mut s, &fs, &l).is_empty(), "no current edit there");
        assert_ne!(s.revision(), toast, "the toast's Undo (kept by revision) does nothing now");
        assert_eq!(s.take_snack(), None);
        assert_eq!(tag_lines(&s), Vec::<String>::new(), "the untag stays");
        // The unmark's step held the mark: it went. The mark's own step (back to the
        // untag alone) and the untag's stay.
        assert_eq!(s.undo(), Some(Kind::Highlights));
        assert_eq!((tag_lines(&s), marked(&s)), (Vec::new(), Vec::new()));
        assert_eq!(s.undo(), Some(Kind::Highlights));
        assert_eq!(tag_lines(&s), [ELF]);
        assert_eq!(s.undo(), None);
        // A rebase that drops nothing keeps the revision.
        let rev = s.revision();
        fs.put(&game_highlight(&l, "50_50_thl.json"), hl_file(&["0,1,1"]).as_bytes());
        rebase_from(&mut s, &fs, &l);
        assert_eq!(s.revision(), rev);
    }

    /// The game writing an untagged or unmarked entry anew (padded, or `1,3,5` for
    /// `1,03,5`) as it closes never brings it back: the remove follows the entry.
    #[test]
    fn remove_follows_an_entry_the_game_rewrote() {
        let (fs, l, mut s) = hl_session(&[("groups_hl.json", hl_file(&[CLERK_BARE, ELF])), ("50_50_thl.json", hl_file(&["1,03,5", "0,9,9"]))]);
        assert_eq!(s.untag(CLERK_BARE), Ok(true));
        assert_eq!(s.unmark(&marker_key(&s, 3203, 3205)), Ok(true));
        fs.put(&game_highlight(&l, "groups_hl.json"), hl_file(&[ELF, CLERK]).as_bytes());
        fs.put(&game_highlight(&l, "50_50_thl.json"), hl_file(&["0,9,9", "1,3,5"]).as_bytes());
        assert!(rebase_from(&mut s, &fs, &l).is_empty());
        assert_eq!(tag_lines(&s), [ELF], "still untagged");
        assert_eq!(marked(&s), [(3209, 3209, 0)], "still unmarked");
        assert_eq!(written_lines(&s, "groups_hl.json").unwrap(), [ELF]);
        assert_eq!(written_lines(&s, "50_50_thl.json").unwrap(), ["0,9,9"]);
        assert_eq!(s.areas_unsaved(), [Area::NpcHighlights, Area::TileMarkers]);
        // Tagged back over the game's line: no change.
        assert_eq!(s.tag_all("Testwick Clerk", &["Talk-to", "", "Bank"]), Ok(true));
        assert_eq!(s.areas_unsaved(), [Area::TileMarkers]);
        // An add of an entry the game wrote too goes.
        assert_eq!(s.mark_tile(2934, 3282, 0), Ok(true));
        fs.put(&game_highlight(&l, "45_51_thl.json"), hl_file(&["0,054,18"]).as_bytes());
        rebase_from(&mut s, &fs, &l);
        assert_eq!(written_lines(&s, "45_51_thl.json"), None, "the game's line, not written again");
        assert_eq!(marked(&s).len(), 2);
    }

    /// A draft of `s`'s Highlights edits alone, of the u0 game.
    fn hl_draft(s: &Session, l: &Layout) -> crate::drafts::Draft {
        crate::drafts::Draft {
            shown: "Test Main · Personal".into(),
            at: NaiveDate::from_ymd_opt(2026, 12, 28).unwrap().and_hms_opt(9, 0, 0).unwrap(),
            source: game(),
            layout: l.clone(),
            files: Vec::new(),
            highlights: s.highlight_ops(),
        }
    }

    /// A draft's Highlights edits go back over the folder as read at the restore, as a
    /// rebase keeps them: an untag and an unmark follow their entries to the lines the
    /// game rewrote them as, a tag the game made too is no change, and the game's other
    /// changes stay. Not an undo step; each area counts one change.
    #[test]
    fn restore_rebases_ops() {
        let (fs, l, mut s) = hl_session(&[("groups_hl.json", hl_file(&[CLERK_BARE, ELF])), ("50_50_thl.json", hl_file(&["1,03,5", "0,9,9"]))]);
        assert_eq!(s.untag(CLERK_BARE), Ok(true));
        assert_eq!(s.unmark(&marker_key(&s, 3203, 3205)), Ok(true));
        assert_eq!(s.mark_tile(2934, 3282, 0), Ok(true));
        assert_eq!(s.tag_all("Zz Game", &["Attack"]), Ok(true));
        let d = hl_draft(&s, &l);
        assert_eq!(d.highlights.len(), 4);
        // Meanwhile the game rewrites the tag padded and the marker unpadded, tags the same
        // NPC as the draft did and another one.
        let game_tag = osrs_formats::tag_line("Zz Game", &["Attack"]).unwrap();
        let other = osrs_formats::tag_line("Zz Other", &["Pick"]).unwrap();
        fs.put(&game_highlight(&l, "groups_hl.json"), hl_file(&[ELF, CLERK, &game_tag, &other]).as_bytes());
        fs.put(&game_highlight(&l, "50_50_thl.json"), hl_file(&["0,9,9", "1,3,5"]).as_bytes());
        let mut now = Session::load(&fs, &l, game());
        let rev = now.revision();
        assert_eq!(crate::drafts::check(&d, &now), crate::drafts::Found::Ready { changed: false, apply: vec![], skip: vec![], merged: vec![], highlights: 3 }, "the game's own tag not counted");
        assert_eq!(crate::drafts::restore(&d, &mut now, &[]), (vec![], HlApplied { applied: 3, skipped: 0, skipped_files: 0 }));
        assert_ne!(now.revision(), rev);
        assert_eq!(tag_lines(&now), [ELF, game_tag.as_str(), other.as_str()], "still untagged; the game's tags stay");
        assert_eq!(marked(&now), [(2934, 3282, 0), (3209, 3209, 0)]);
        assert_eq!(written_lines(&now, "groups_hl.json").unwrap(), [ELF, game_tag.as_str(), other.as_str()]);
        assert_eq!(written_lines(&now, "50_50_thl.json").unwrap(), ["0,9,9"]);
        assert_eq!(now.dirty(), [Kind::Highlights]);
        assert_eq!((now.changes(), now.areas_unsaved()), (2, vec![Area::NpcHighlights, Area::TileMarkers]));
        assert_eq!(now.undo(), None, "not an undo step");
        // Its draft holds the edits as they are now.
        assert_eq!(now.highlight_ops().len(), 3);
    }

    /// A draft's Highlights edits of a file that can't be edited now (it no longer reads)
    /// are left out and counted; the others go back. With the folder unreadable none do,
    /// and with nothing else to restore the draft has nothing to restore.
    #[test]
    fn restore_skips_when_unreadable() {
        let (fs, l, mut s) = hl_session(&[("groups_hl.json", hl_file(&[ELF]))]);
        assert_eq!(s.tag_all("Testwick Clerk", &["Talk-to", "", "Bank"]), Ok(true));
        assert_eq!(s.untag(ELF), Ok(true));
        assert_eq!(s.mark_tile(2934, 3282, 0), Ok(true));
        let d = hl_draft(&s, &l);
        fs.put(&game_highlight(&l, "groups_hl.json"), b"{");
        let mut now = Session::load(&fs, &l, game());
        assert_eq!(crate::drafts::check(&d, &now), crate::drafts::Found::Ready { changed: false, apply: vec![], skip: vec![], merged: vec![], highlights: 1 });
        assert_eq!(crate::drafts::restore(&d, &mut now, &[]), (vec![], HlApplied { applied: 1, skipped: 2, skipped_files: 1 }), "the tag and the untag");
        assert_eq!(marked(&now), [(2934, 3282, 0)]);
        assert!(tag_lines(&now).is_empty(), "nothing read of the file");
        assert_eq!(written_lines(&now, "groups_hl.json"), None, "never written");
        assert_eq!((now.dirty(), now.areas_unsaved()), (vec![Kind::Highlights], vec![Area::TileMarkers]));
        assert_eq!(crate::drafts::hl_skip_line(2, 1), "2 Highlights changes are not restored: the file they change can't be edited now.");
        assert_eq!(crate::drafts::hl_skip_line(2, 2), "2 Highlights changes are not restored: the files they change can't be edited now.");
        assert_eq!(crate::drafts::hl_skip_line(1, 1), "1 Highlights change is not restored: the file it changes can't be edited now.");
        // The whole folder unreadable: none go back.
        fs.fail_reads_under(game_highlight(&l, "").trim_end_matches('/'));
        let mut now = Session::load(&fs, &l, game());
        assert!(matches!(&*now.highlights(), HighlightsRead::Unreadable(_)));
        assert_eq!(crate::drafts::check(&d, &now), crate::drafts::Found::Nothing(vec![]));
        let rev = now.revision();
        assert_eq!(now.apply_highlight_ops(&d.highlights), HlApplied { applied: 0, skipped: 3, skipped_files: 2 });
        assert_eq!((now.revision(), now.dirty()), (rev, vec![]), "nothing changed");
    }

    /// A draft of an opened folder holding no game file (only Highlights, or nothing yet)
    /// is restored, not taken for gone; it is gone when the folder itself is gone.
    #[test]
    fn folder_draft_of_highlights_alone_is_not_gone() {
        let (fs, l) = seeded(PREFS);
        let folder = SaveTarget::Folder { dir: "/w/out".into(), backup_dir: "/w/osrs_backups/out".into() };
        fs.put("/w/out/Highlights/groups_hl.json", hl_file(&[ELF]).as_bytes());
        let mut s = Session::load(&fs, &l, folder.clone());
        assert!(!s.read_any());
        assert_eq!(s.tag_all("Testwick Clerk", &["Talk-to", "", "Bank"]), Ok(true));
        let mut d = hl_draft(&s, &l);
        d.source = folder.clone();
        let now = Session::load(&fs, &l, folder.clone());
        let ready = crate::drafts::Found::Ready { changed: false, apply: vec![], skip: vec![], merged: vec![], highlights: 1 };
        assert_eq!(crate::drafts::check_in(&d, &now, true), ready, "only Highlights in it");
        assert_eq!(crate::drafts::check_in(&d, &now, false), ready, "its Highlights read: there");
        // An empty folder: there, or gone.
        fs.remove("/w/out/Highlights/groups_hl.json");
        let now = Session::load(&fs, &l, folder);
        assert_eq!(crate::drafts::check_in(&d, &now, true), ready, "empty, still there");
        assert_eq!(crate::drafts::check_in(&d, &now, false), crate::drafts::Found::Gone);
        // A game source holding none of its files stays gone.
        let mut g = d.clone();
        g.source = game();
        let none = Session::load(&MemFs::new(), &l, game());
        assert!(!none.read_any());
        assert_eq!(crate::drafts::check_in(&g, &none, true), crate::drafts::Found::Gone);
    }

    /// A draft whose Highlights edits the folder holds already (the game made them) has
    /// nothing to restore: none counted, nothing left out, and putting it back changes
    /// nothing.
    #[test]
    fn restore_of_edits_made_already_is_nothing() {
        let (fs, l, mut s) = hl_session(&[("groups_hl.json", hl_file(&[ELF]))]);
        assert_eq!(s.tag_all("Testwick Clerk", &["Talk-to", "", "Bank"]), Ok(true));
        assert_eq!(s.untag(ELF), Ok(true));
        let d = hl_draft(&s, &l);
        fs.put(&game_highlight(&l, "groups_hl.json"), hl_file(&[CLERK_BARE]).as_bytes());
        let mut now = Session::load(&fs, &l, game());
        assert_eq!(crate::drafts::check(&d, &now), crate::drafts::Found::Nothing(vec![]));
        assert_eq!(crate::drafts::hl_check(&d, &now), crate::drafts::HlCheck::default());
        let rev = now.revision();
        assert_eq!(now.apply_highlight_ops(&d.highlights), HlApplied::default());
        assert_eq!((now.revision(), now.dirty()), (rev, vec![]));
    }

    /// An untag kept by an undo step follows the entry too: untagged, then a tile marked
    /// (its step holds the untag), the game writes the tag padded; undoing the mark puts
    /// back an untag of the line the folder has now, so the tag stays off.
    #[test]
    fn undo_step_remove_follows_an_entry_the_game_rewrote() {
        let (fs, l, mut s) = hl_session(&[("groups_hl.json", hl_file(&[CLERK_BARE, ELF]))]);
        assert_eq!(s.untag(CLERK_BARE), Ok(true));
        assert_eq!(s.mark_tile(2934, 3282, 0), Ok(true));
        fs.put(&game_highlight(&l, "groups_hl.json"), hl_file(&[ELF, CLERK]).as_bytes());
        assert!(rebase_from(&mut s, &fs, &l).is_empty());
        assert_eq!(s.undo(), Some(Kind::Highlights));
        assert_eq!(tag_lines(&s), [ELF], "still untagged after the undo");
        assert_eq!(written_lines(&s, "groups_hl.json").unwrap(), [ELF]);
        assert!(marked(&s).is_empty());
        assert_eq!(s.redo(), Some(Kind::Highlights));
        assert_eq!(tag_lines(&s), [ELF], "and after the redo");
        assert_eq!(marked(&s), [(2934, 3282, 0)]);
    }

    /// A save writes the Highlights edits alone (no file edited): its report has no
    /// failure, and the folder read again shows them, nothing unsaved.
    #[test]
    fn save_writes_highlight_edits_alone() {
        let (fs, l, mut s) = hl_session(&[("groups_hl.json", hl_file(&[ELF]))]);
        assert_eq!(s.tag_all("Testwick Clerk", &["Talk-to", "", "Bank"]), Ok(true));
        let rep = s.save(&fs, &l, now()).unwrap();
        assert_eq!(rep.op_failures(), 0, "{:#?}", rep.lines);
        let back = Session::load(&fs, &l, game());
        assert_eq!(tag_lines(&back), [ELF, CLERK]);
        assert!(back.dirty().is_empty());
    }

    /// The edits after a save that wrote the snapshot's: what the session shows stays,
    /// and is unsaved exactly where the files written differ from it. A tag the save
    /// wrote and untagged meanwhile is a remove now (the netted edits alone would say
    /// nothing); a tile marked meanwhile an add.
    #[test]
    fn adopt_saved_keeps_edits_made_after_the_snapshot() {
        let (fs, l, mut s) = hl_session(&[("groups_hl.json", hl_file(&[ELF]))]);
        assert_eq!(s.tag_all("Testwick Clerk", &["Talk-to", "", "Bank"]), Ok(true));
        let snap = s.snapshot();
        let written = snap.highlight_files();
        assert_eq!(s.untag(CLERK), Ok(true));
        assert_eq!(s.mark_tile(2934, 3282, 0), Ok(true));
        assert_eq!(snap.save(&fs, &l, now()).unwrap().op_failures(), 0);
        let saved = Session::load(&fs, &l, game());
        s.adopt_saved(&saved, &written);
        assert_eq!(tag_lines(&s), [ELF], "shown as before");
        assert_eq!(marked(&s), [(2934, 3282, 0)]);
        assert_eq!(written_lines(&s, "groups_hl.json").unwrap(), [ELF], "the untag is unsaved");
        assert_eq!(written_lines(&s, "45_51_thl.json").unwrap(), ["0,54,18"]);
        assert_eq!(s.changes_by_area(), [(Area::NpcHighlights, 1), (Area::TileMarkers, 1)]);
        assert!(!s.can_undo(), "a save's history goes");
        // Only a tile marked after the snapshot: the tag written is no edit any more.
        let (fs, l, mut s) = hl_session(&[("groups_hl.json", hl_file(&[ELF]))]);
        assert_eq!(s.tag_all("Testwick Clerk", &["Talk-to", "", "Bank"]), Ok(true));
        let snap = s.snapshot();
        snap.save(&fs, &l, now()).unwrap();
        assert_eq!(s.mark_tile(2934, 3282, 0), Ok(true));
        s.adopt_saved(&Session::load(&fs, &l, game()), &snap.highlight_files());
        assert_eq!(s.areas_unsaved(), [Area::TileMarkers], "the tag saved");
    }

    /// A save went through but its Highlights couldn't be read back: the files it wrote
    /// are the base as written, nothing is kept ("the game changed" it isn't), and only
    /// what wasn't written stays unsaved; the next check reads them again.
    #[test]
    fn unreadable_read_back_keeps_nothing_written() {
        let (fs, l, mut s) = hl_session(&[("groups_hl.json", hl_file(&[ELF]))]);
        assert_eq!(s.tag_all("Testwick Clerk", &["Talk-to", "", "Bank"]), Ok(true));
        let snap = s.snapshot();
        let written = snap.highlight_files();
        assert_eq!(s.mark_tile(2934, 3282, 0), Ok(true));
        assert_eq!(snap.save(&fs, &l, now()).unwrap().op_failures(), 0);
        let mut back = Session::load(&fs, &l, game());
        back.reload_highlights(HighlightsRead::Unreadable("su refused".into()), FileSet::new());
        // Edited meanwhile (the tile) ...
        s.adopt_saved(&back, &written);
        assert!(s.highlights_kept().is_empty(), "nothing kept");
        assert_eq!(tag_lines(&s), [ELF, CLERK]);
        assert_eq!(s.areas_unsaved(), [Area::TileMarkers], "the tag written, the tile not");
        // ... or not: nothing left.
        let mut fresh = back.clone();
        fresh.carry_highlight_edits(&snap, &written);
        assert!(fresh.highlights_kept().is_empty() && fresh.dirty().is_empty(), "{:?}", fresh.dirty());
        assert_eq!(tag_lines(&fresh), [ELF, CLERK]);
        // The next check reads them again: no change.
        assert!(rebase_from(&mut s, &fs, &l).is_empty());
        assert_eq!(s.areas_unsaved(), [Area::TileMarkers]);
    }

    /// A file whose edits a rebase couldn't apply (the game made it unparsable) keeps its
    /// old base, and a save never writes it: a failed line, the game's file as it is (the
    /// other files' edits are written). "Use the game's" drops its edits.
    #[test]
    fn save_never_writes_a_kept_file() {
        let (fs, l, mut s) = hl_session(&[("groups_hl.json", hl_file(&[ELF]))]);
        assert_eq!(s.tag_all("Testwick Clerk", &["Talk-to", "", "Bank"]), Ok(true));
        assert_eq!(s.mark_tile(2934, 3282, 0), Ok(true));
        fs.put(&game_highlight(&l, "groups_hl.json"), b"{");
        assert_eq!(rebase_from(&mut s, &fs, &l), ["groups_hl.json"]);
        assert_eq!(s.highlights_kept(), ["groups_hl.json"]);
        let rep = s.save(&fs, &l, now()).unwrap();
        assert!(rep.op_failures() > 0, "{:#?}", rep.lines);
        assert_eq!(fs.get(&game_highlight(&l, "groups_hl.json")).unwrap(), b"{", "never written over");
        s.drop_highlight_edits(&s.highlights_kept());
        let kept = rebase_from(&mut s, &fs, &l);
        assert!(kept.is_empty(), "{kept:?}");
        assert!(s.highlights_kept().is_empty());
        assert!(s.areas_unsaved().is_empty(), "the tile went in with the failed save: {:?}", s.areas_unsaved());
        assert_eq!(fs.get(&game_highlight(&l, "groups_hl.json")).unwrap(), b"{");
        assert!(fs.get(&game_highlight(&l, "45_51_thl.json")).is_some());
    }

    /// Edits a save didn't write are carried onto the session read back, unsaved; those
    /// it wrote are not.
    #[test]
    fn carry_keeps_edits_not_written() {
        let (fs, l, mut s) = hl_session(&[("groups_hl.json", hl_file(&[ELF]))]);
        assert_eq!(s.tag_all("Testwick Clerk", &["Talk-to", "", "Bank"]), Ok(true));
        assert_eq!(s.mark_tile(2934, 3282, 0), Ok(true));
        // Only the tags file written (as a save that left the other out would).
        let groups = s.highlight_files().into_iter().find(|(n, _)| bare(n) == HL_TAGS).unwrap();
        fs.put(&game_highlight(&l, HL_TAGS), &groups.1);
        let mut back = Session::load(&fs, &l, game());
        back.carry_highlight_edits(&s, std::slice::from_ref(&groups));
        assert_eq!(tag_lines(&back), [ELF, CLERK]);
        assert_eq!(marked(&back), [(2934, 3282, 0)]);
        assert_eq!(back.areas_unsaved(), [Area::TileMarkers]);
        assert_eq!(back.changes(), 1);
    }

    /// Two lines of one entry untagged, then the entry tagged again: its own line comes
    /// back first, so tagging once more is no change.
    #[test]
    fn add_cancels_its_own_line_before_another_of_the_entry() {
        let (_, _, mut s) = hl_session(&[("groups_hl.json", hl_file(&[CLERK_BARE, ELF, CLERK]))]);
        assert_eq!(s.untag(CLERK_BARE), Ok(true));
        assert_eq!(s.untag(CLERK), Ok(true));
        assert_eq!(s.tag_all("Testwick Clerk", &["Talk-to", "", "Bank"]), Ok(true));
        assert_eq!(tag_lines(&s), [ELF, CLERK], "the padded line came back, the line it is");
        assert_eq!(s.untag(CLERK), Ok(true));
        assert_eq!(s.tag_all("Testwick Clerk", &["Talk-to", "", "Bank"]), Ok(true));
        assert_eq!(s.areas_unsaved(), [Area::NpcHighlights], "one line of it still off");
        assert_eq!(written_lines(&s, "groups_hl.json").unwrap(), [ELF, CLERK]);
    }

    #[test]
    fn new_highlight_edit_clears_redo() {
        let (_, _, mut s) = hl_session(&[]);
        assert_eq!(s.tag_all("Testwick Clerk", &["Talk-to"]), Ok(true));
        assert_eq!(s.undo(), Some(Kind::Highlights));
        assert!(s.can_redo());
        assert_eq!(s.mark_tile(2934, 3282, 0), Ok(true));
        assert!(!s.can_redo(), "a new edit clears what was undone");
        assert_eq!(s.redo(), None);
        assert!(tag_lines(&s).is_empty());
    }

    /// A marker stored as `1,03,5` moved away and back: the line as read stays, no change.
    #[test]
    fn move_back_onto_a_line_written_otherwise_is_no_change() {
        let (_, _, mut s) = hl_session(&[("50_50_thl.json", hl_file(&["0,9,9", "1,03,5"]))]);
        assert_eq!(s.move_marker(&marker_key(&s, 3203, 3205), 2934, 3282, 0), Ok(true));
        assert_eq!(s.move_marker(&marker_key(&s, 2934, 3282), 3203, 3205, 1), Ok(true));
        assert_eq!((s.dirty(), s.highlight_files()), (Vec::new(), Vec::new()));
        assert_eq!(shown(&s).markers.iter().map(|m| m.line.as_str()).collect::<Vec<_>>(), ["0,9,9", "1,03,5"]);
    }

    /// A read of the Highlights that failed for a moment (su refused, say) keeps the base
    /// and the edits as they were and marks nothing kept: a save then says they can't be
    /// read now (never "the game changed" them) and writes none of them; once they read
    /// again as before, the save writes them.
    #[test]
    fn brief_read_failure_keeps_nothing() {
        let (fs, l, mut s) = hl_session(&[("groups_hl.json", hl_file(&[ELF]))]);
        assert_eq!(s.tag_all("Testwick Clerk", &["Talk-to", "", "Bank"]), Ok(true));
        fs.fail_reads_under(game_highlight(&l, "").trim_end_matches('/'));
        assert!(rebase_from(&mut s, &fs, &l).is_empty(), "nothing kept");
        assert!(s.highlights_kept().is_empty());
        assert_eq!(tag_lines(&s), [ELF, CLERK], "the edit still shown");
        let rep = s.save(&fs, &l, now()).unwrap();
        assert!(rep.lines.iter().any(|x| x.text.contains("Highlights can't be read now")), "{:#?}", rep.lines);
        assert!(!rep.lines.iter().any(|x| x.text.contains("the game changed")), "{:#?}", rep.lines);
        fs.clear_failures();
        assert_eq!(written_lines(&Session::load(&fs, &l, game()), "groups_hl.json"), None, "never written");
        assert!(rebase_from(&mut s, &fs, &l).is_empty());
        assert!(s.highlights_kept().is_empty());
        let rep = s.save(&fs, &l, now()).unwrap();
        assert_eq!(rep.op_failures(), 0, "{:#?}", rep.lines);
        assert_eq!(tag_lines(&Session::load(&fs, &l, game())), [ELF, CLERK], "written");
    }

    /// A kept file's edits are never written; the other Highlights files' edits are, and
    /// the save still fails (so nothing is taken for saved that wasn't).
    #[test]
    fn save_writes_the_files_not_kept() {
        let (fs, l, mut s) = hl_session(&[("groups_hl.json", hl_file(&[ELF]))]);
        assert_eq!(s.tag_all("Testwick Clerk", &["Talk-to", "", "Bank"]), Ok(true));
        assert_eq!(s.mark_tile(2934, 3282, 0), Ok(true));
        fs.put(&game_highlight(&l, "groups_hl.json"), b"{");
        assert_eq!(rebase_from(&mut s, &fs, &l), ["groups_hl.json"]);
        let rep = s.save(&fs, &l, now()).unwrap();
        assert!(rep.op_failures() > 0, "{:#?}", rep.lines);
        assert_eq!(fs.get(&game_highlight(&l, "groups_hl.json")).unwrap(), b"{", "the kept file never written over");
        assert!(fs.get(&game_highlight(&l, "45_51_thl.json")).is_some(), "the tile's file written");
        let line = "Not saved: groups_hl.json: the game changed it since it was read, and your changes can't be put on its version";
        assert!(rep.lines.iter().any(|x| x.text == line), "{:#?}", rep.lines);
    }

    /// A marker moved into another region is one edit in two files: when one of them is
    /// kept, the save writes neither (the other would put the marker in both places), and
    /// "Use the game's" on the kept one takes the whole move back, the other file's half
    /// too. A file's other edits are still written.
    #[test]
    fn a_move_across_regions_is_saved_or_kept_whole() {
        let (fs, l, mut s) = hl_session(&[("45_51_thl.json", hl_file(&["0,54,18"]))]);
        let key = marker_key(&s, 2934, 3282);
        assert_eq!(s.move_marker(&key, 2950, 3282, 0), Ok(true), "into region 46_51");
        assert_eq!(s.tag_all("Testwick Clerk", &["Talk-to"]), Ok(true));
        fs.put(&game_highlight(&l, "45_51_thl.json"), b"{");
        assert_eq!(rebase_from(&mut s, &fs, &l), ["45_51_thl.json"]);
        let rep = s.save(&fs, &l, now()).unwrap();
        assert!(rep.op_failures() > 0, "{:#?}", rep.lines);
        assert_eq!(fs.get(&game_highlight(&l, "45_51_thl.json")).unwrap(), b"{");
        assert!(fs.get(&game_highlight(&l, "46_51_thl.json")).is_none(), "the move's other half not written");
        assert!(fs.get(&game_highlight(&l, "groups_hl.json")).is_some(), "another edit written");
        let line = "Not saved with it: 46_51_thl.json: a marker was moved between them";
        assert!(rep.lines.iter().any(|x| x.text == line), "{:#?}", rep.lines);
        s.drop_highlight_edits(&s.highlights_kept());
        assert!(written_lines(&s, "46_51_thl.json").is_none(), "the whole move taken back");
        assert!(shown(&s).markers.iter().all(|m| (m.x, m.y) != (2950, 3282)));
    }

    /// A name tagged with the game's markup is named without it on the change sheet, as
    /// the list and the toasts name it; an untag is "Untagged" in both.
    #[test]
    fn tag_names_without_markup_and_untag_words() {
        let (_, _, mut s) = hl_session(&[("groups_hl.json", hl_file(&[ELF]))]);
        assert_eq!(s.tag_all("<col=ffff00>Testwick Clerk</col>", &["Talk-to"]), Ok(true));
        assert_eq!(s.take_snack().map(|n| n.text).as_deref(), Some("Tagged \"Testwick Clerk\""));
        assert_eq!(s.changes_named_by_area(), [(Area::NpcHighlights, 1, vec!["Tagged Testwick Clerk \u{b7} Talk-to".to_string()])]);
        assert_eq!(s.untag(ELF), Ok(true));
        assert_eq!(s.take_snack().map(|n| n.text).as_deref(), Some("Untagged \"Testmoor Elf\""));
    }
}
