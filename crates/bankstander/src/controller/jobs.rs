//! The job runner: one job at a time (and the quiet disk read beside it), each on its own
//! thread with the files (`FsMaker`); what jobs send back (`Job`), the work they do, and
//! the Results log they end in.

use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;
use crate::background::{panic_for_log, PANIC_TEXT_LOGGED};

/// Each save's session revision, and whether its workspace came with undo steps (EC-8:
/// a save's job gets a snapshot, never the whole history). Revisions are unique in the
/// process, so tests running side by side each find their own.
#[cfg(test)]
pub(crate) static SAVED_WITH_UNDO: std::sync::Mutex<Vec<(u64, bool)>> = std::sync::Mutex::new(Vec::new());

/// File operations running now (each job counts from its start until its thread ends).
pub(super) static RUNNING: AtomicUsize = AtomicUsize::new(0);

/// How many file operations run now; a restart waits for them (see `restart`).
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub(crate) fn jobs_running() -> usize {
    RUNNING.load(Ordering::SeqCst)
}

/// Counts one running job while it lives (dropped when the job's thread ends, panic or not).
struct Running;

impl Running {
    pub(super) fn start() -> Running {
        RUNNING.fetch_add(1, Ordering::SeqCst);
        Running
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        RUNNING.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Makes the `Fs` for a background job: root access on Android, plain files elsewhere.
#[derive(Clone)]
pub(crate) struct FsMaker {
    /// App-writable scratch dir that root writes are staged in (Android).
    pub tmp_dir: PathBuf,
    /// Hands every job this one `Fs` instead (the UI tests' in-memory folders).
    #[cfg(test)]
    pub(super) shared: Option<Arc<dyn Fs + Send + Sync>>,
    /// How many `Fs` were made: on the phone each is a root shell (one `su`).
    #[cfg(test)]
    pub(super) made: Arc<AtomicUsize>,
}

impl std::fmt::Debug for FsMaker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FsMaker").field("tmp_dir", &self.tmp_dir).finish_non_exhaustive()
    }
}

impl FsMaker {
    pub(crate) fn new(tmp_dir: PathBuf) -> FsMaker {
        FsMaker {
            tmp_dir,
            #[cfg(test)]
            shared: None,
            #[cfg(test)]
            made: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// Hands every job (and the settings writer) `fs` instead of the platform's.
    #[cfg(test)]
    pub(crate) fn use_for_test(&mut self, fs: Arc<osrs_sync::MemFs>) {
        self.shared = Some(fs);
    }

    /// [`FsMaker::use_for_test`] with any `Fs` (one that holds its writes, say).
    #[cfg(test)]
    pub(crate) fn use_any_for_test(&mut self, fs: Arc<dyn Fs + Send + Sync>) {
        self.shared = Some(fs);
    }

    /// Files that remember nothing they read (no `CachedFs`): the settings writer keeps
    /// one for a while (one root shell for many writes), and must read its file afresh
    /// each time.
    pub(crate) fn make_uncached(&self) -> Box<dyn Fs + Send> {
        #[cfg(test)]
        self.made.fetch_add(1, Ordering::SeqCst);
        #[cfg(test)]
        if let Some(fs) = &self.shared {
            return Box::new(fs.clone());
        }
        #[cfg(target_os = "android")]
        {
            Box::new(osrs_sync::RootFs::new(self.tmp_dir.clone()))
        }
        #[cfg(not(target_os = "android"))]
        {
            Box::new(osrs_sync::LocalFs)
        }
    }

    /// How many `Fs` this maker (and its clones) made so far, as a function.
    #[cfg(test)]
    pub(crate) fn made_for_test(&self) -> impl Fn() -> usize {
        let made = self.made.clone();
        move || made.load(Ordering::SeqCst)
    }

    /// One job's files, remembering what the job read (`CachedFs`: on the phone each
    /// file operation is a root command, and a job checks the same files many times).
    pub(crate) fn make(&self) -> Box<dyn Fs + Send> {
        #[cfg(test)]
        self.made.fetch_add(1, Ordering::SeqCst);
        #[cfg(test)]
        if let Some(fs) = &self.shared {
            return Box::new(osrs_sync::CachedFs::new(fs.clone()));
        }
        #[cfg(target_os = "android")]
        {
            Box::new(osrs_sync::CachedFs::new(osrs_sync::RootFs::new(self.tmp_dir.clone())))
        }
        #[cfg(not(target_os = "android"))]
        {
            Box::new(osrs_sync::CachedFs::new(osrs_sync::LocalFs))
        }
    }
}

/// Why a run did nothing: osrs-sync refused, or the editor itself did.
pub(crate) enum Refusal {
    Sync(Refused),
    /// The account (named so) is open in the editor with unsaved changes.
    Unsaved(String),
    /// The account (named so) has no game folder, copy, backups or removed line left to
    /// delete.
    NothingToDelete(String),
    /// Removing the account (named so) while it is open with unsaved changes.
    UnsavedRemove(String),
    /// The open session (named so) was edited while an open ran, so it was kept.
    EditedMeanwhile(String),
    /// The account (named so) is open with a file read only: it is in a version
    /// bankstander doesn't know, not accepted (see `crate::versions`).
    ReadOnly { name: String, file: &'static str, version: String },
}

impl From<Refused> for Refusal {
    fn from(r: Refused) -> Refusal {
        Refusal::Sync(r)
    }
}

pub(crate) struct Run {
    pub(crate) title: String,
    pub(crate) at: String,
    /// The sync folder: paths under it are shown relative to it.
    pub(crate) base: PathBuf,
    pub(crate) result: Result<Report, Refusal>,
}

/// What an account read found: the accounts found on this side and their files, the
/// accounts with copies, and (when asked for) every one's name; `root` is whether root
/// access works (nothing is read without it).
pub(crate) struct StatusData {
    pub(crate) found: Vec<AccountId>,
    pub(crate) rows: Vec<StatusRow>,
    pub(crate) copies: Vec<AccountId>,
    /// The accounts with backups to restore.
    pub(crate) backups: Vec<AccountId>,
    /// The time of each one's newest backup set.
    pub(crate) last_backup: Vec<(AccountId, chrono::DateTime<chrono::Utc>)>,
    /// The accounts removed from the app (left out of the lists above).
    pub(crate) removed: Vec<AccountId>,
    /// The removed accounts with a game folder on this side.
    pub(crate) removed_found: Vec<AccountId>,
    pub(crate) names: Option<Vec<(AccountId, Option<String>)>>,
    pub(crate) root: bool,
    /// "Keep backups" as saved in the sync folder (`None`: no sync folder, or no root).
    pub(crate) keep: Option<Keep>,
    /// What couldn't be read (a failed check is shown, never read as "nothing there").
    pub(crate) problems: Vec<String>,
    /// The game was running (an unreadable process list is not).
    pub(crate) running: bool,
    /// The PC client's users folder is there (a failed check counts as there).
    pub(crate) pc_client: bool,
    /// The sync folder's settings file as read (`None`: not read, or no sync folder).
    pub(crate) settings: Option<osrs_sync::settings::Doc>,
    /// The PC client's folder as this read looked for it (desktop; `None`: not looked for).
    pub(crate) game: Option<crate::game_folder::GameFolder>,
}

/// A save, the session read back from disk if every write succeeded, the copy run
/// after it ("Save and copy", with its number of targets), the saved session's
/// revision and source, and the instant the save ran at (its backups are named by it).
/// `then`: what "Save first" asked for, run once the save has gone through (it travels
/// with the save job, so a save that ends without a result drops it).
pub(crate) struct Saved {
    pub(crate) run: Run,
    pub(crate) reloaded: Option<Box<Workspace>>,
    pub(crate) copied: Option<(Run, usize)>,
    pub(crate) revision: u64,
    pub(crate) source: SaveTarget,
    pub(crate) at: chrono::DateTime<chrono::Utc>,
    pub(crate) then: Option<Then>,
    /// The files the save wrote to the source and their bytes, by their names in it (see
    /// `save_run`).
    pub(crate) written: Vec<(RelName, Vec<u8>)>,
    /// The Highlights the saved session's edits were made over (as its disk check read
    /// them, what they read as and the files), and the files its snapshot had before
    /// that check: the open session is rebased on them before the save is taken in, so
    /// what it shows of the game's changes is what the save wrote over, but only while
    /// its own base is still the one the snapshot started from (a newer read, say a
    /// check on coming back while it saved, is kept). `None`: nothing saved.
    pub(crate) hl_base: Option<SavedBase>,
    /// The Highlights as the save read them back (what they read as, the files), when a
    /// copy that followed it ("Save and copy") wrote the source again, so `reloaded` is
    /// the copy's: the edits are carried onto the save's own read-back, then rebased on
    /// the copy's (the copy's version wins over what the save wrote).
    pub(crate) saved_hl: Option<(HighlightsRead, FileSet)>,
}

/// See [`Saved::hl_base`]: the files the snapshot started from, then the Highlights as
/// the save's check read them.
pub(crate) type SavedBase = (FileSet, HighlightsRead, FileSet);

/// A kind's files in a folder and what they are, by name (none: it has no file there), or
/// why they couldn't be checked (`osrs_sync::stat_sets`).
pub(crate) type KindInfo = std::io::Result<Vec<(RelName, osrs_sync::FileInfo)>>;

pub(crate) enum Job {
    /// What an account read found (see [`StatusData`]).
    Status(StatusData),
    /// A smaller N, or bringing back the removed account `back`, would delete these
    /// backups: the confirm asks first.
    RetentionAsk { keep: Keep, doomed: Vec<retention::Backup>, back: Option<AccountId> },
    /// A run, and the open session read again if the run wrote its files.
    Ran(Run, Option<Reread>),
    /// A copy to `n` accounts: its run, and the open session read again if it wrote its files.
    Copied { run: Run, reread: Option<Reread>, n: usize },
    /// A delete of this account's folders: its run (refused, failed or done).
    Deleted(Run, AccountId),
    /// A finished save (see [`Saved`]).
    Saved(Box<Saved>),
    /// A session read: the open session's revision when the read started (`None`: none
    /// was open), the run's title, should it not replace that session, and whether it is
    /// an open the user asked for (`edit`: the app then shows its swaps), not a re-read.
    Opened { ws: Box<Workspace>, revision: Option<u64>, title: String, edit: bool },
    /// "Refresh fonts": the run, and the fonts if they were built and saved.
    Fonts(Run, Option<Vec<(Face, Vec<u8>)>>),
    /// What deleting an account would remove, found afresh (or why it is refused), with
    /// the files of each folder listed for the delete dialog: game folder, copy, backups.
    DeleteAsk { account: AccountId, plan: Result<(DeletePlan, [Option<DeletePart>; 3]), Refused> },
    /// An account's backup sets, listed afresh for the Backups list (with which files are
    /// the same as the game's now), or why they couldn't be (see `list_for_backups`).
    BackupsListed { account: AccountId, folder: String, sets: Result<ListedSets, String> },
    /// A restore of a backup (made `at`, as shown) into this account's game files: its
    /// run, and the open session of the account read again (`reloaded`, when the restore
    /// went through) if it is still at `revision`, the one it was at when the restore began.
    Restored { run: Run, account: AccountId, at: String, reloaded: Option<Box<Workspace>>, revision: u64 },
    /// "Back up now" of this account: its run, and its Backups list read again when it
    /// was started from there (the folder as shown, and the sets or why not).
    BackedUp { run: Run, account: AccountId, listed: Option<(String, Result<ListedSets, String>)> },
    /// The backups of a save's account, listed to find `backups`, the ones the save made
    /// of the game files it wrote over (its restore point), or why they couldn't be.
    SaveBackupListed { account: AccountId, backups: Vec<PathBuf>, sets: Result<Vec<BackupSet>, String> },
    /// Removing this account from the app (or bringing it back): its run, and whether
    /// it is now removed (the removal was written).
    Removed(Run, AccountId, bool),
    /// The draft found at start-up, and its source read afresh.
    /// `settings`: the sync folder's settings file, read first when it wasn't read yet (the
    /// phone at start), so the draft check knows the "Continue" answers.
    /// `folder_there`: whether the source folder is there, for an opened folder (see
    /// `drafts::check_in`).
    DraftChecked { stored: Box<Stored>, ws: Box<Workspace>, settings: Option<osrs_sync::settings::Doc>, folder_there: bool },
    /// "Copy settings…" of an account with no game folder on this device: its copy's
    /// files as checked (for the Copy dialog: which there are, and when last written).
    CopySource { from: AccountId, files: Vec<(Kind, KindInfo)> },
    /// The Copy dialog's choice, whether the game is closed (`check_closed`), and, unless
    /// it runs, the change check of `CopyChecked` made in the same job.
    CopyClosed { dialog: CopyDialog, closed: Result<(), Refused>, found: Option<Result<Checked, Refused>> },
    /// The Copy dialog's choice, and the game files it would replace although they
    /// changed since the last copy, and those that couldn't be checked (or why nothing
    /// could be).
    CopyChecked { dialog: CopyDialog, found: Result<Checked, Refused> },
    /// A job that changed some accounts' files (`job`), and what an account read finds
    /// about those accounts now, read in the same job (see [`StatusPatch`]): it is taken
    /// in instead of reading every account again.
    WithStatus(Box<Job>, StatusPatch),
    /// The open session (at `revision` when the job began) checked against its files on
    /// disk: `ws` is it with the changed files that had no edits read again (`reloaded`).
    /// Before a save, the changed files with edits are merged with the game's version
    /// where nothing clashed (`merged`); `conflicts` are the others (on a return check,
    /// every changed file with edits). `check` says what follows. `highlights`: its
    /// Highlights as the check read them (what they read as, and the files), when it did.
    DiskChecked { ws: Box<Workspace>, revision: u64, reloaded: Vec<FileKind>, merged: Vec<FileKind>, conflicts: Vec<Conflict>, check: Check, highlights: Option<(HighlightsRead, FileSet)> },
}

/// What an account read finds about some accounts, read at the end of a job that
/// changed only their files (a save, a copy, a restore): their files, whether they have a
/// copy and backups, their newest backup, their names (when asked), and whether the game
/// runs. Taken in by [`Controller::apply_patch`].
pub(crate) struct StatusPatch {
    pub(crate) accounts: Vec<AccountId>,
    pub(crate) rows: Vec<StatusRow>,
    pub(crate) copies: Vec<AccountId>,
    pub(crate) backups: Vec<AccountId>,
    pub(crate) last_backup: Vec<(AccountId, chrono::DateTime<chrono::Utc>)>,
    pub(crate) names: Option<Vec<(AccountId, Option<String>)>>,
    pub(crate) running: bool,
}

/// `job`, with what an account read finds about `accounts` now (see [`StatusPatch`]), read
/// with the job's own files: most of it is already known to them, so it costs a few root
/// commands, not a job and a whole read of its own. Without root, or with no accounts,
/// `job` alone (the accounts are then read again as before). `names`: their names too.
pub(super) fn with_status(fs: &dyn Fs, l: &Layout, job: Job, accounts: &[AccountId], names: bool) -> Job {
    if accounts.is_empty() || !fs.root_ok() {
        return job;
    }
    let mut accounts: Vec<AccountId> = accounts.to_vec();
    accounts.sort_by(|a, b| a.order_key().cmp(&b.order_key()));
    accounts.dedup();
    let rows = osrs_sync::status_for(fs, l, &accounts);
    let has = osrs_sync::has_copies(fs, l, &accounts);
    let copies = accounts.iter().zip(has).filter(|(_, h)| *h).map(|(a, _)| a.clone()).collect();
    let last: Vec<(AccountId, Option<chrono::DateTime<chrono::Utc>>)> = accounts.iter().map(|a| (a.clone(), osrs_sync::last_backup_at(fs, l, a))).collect();
    let backups = last.iter().filter(|(_, at)| at.is_some()).map(|(a, _)| a.clone()).collect();
    let last_backup = last.iter().filter_map(|(a, at)| Some((a.clone(), (*at)?))).collect();
    let names = names.then(|| osrs_sync::read_names(fs, l, &accounts));
    let running = matches!(fs.game_running(), Ok(true));
    Job::WithStatus(Box::new(job), StatusPatch { accounts, rows, copies, backups, last_backup, names, running })
}

/// The open session after a run that wrote some of its files.
pub(crate) struct Reread {
    /// Its source and revision when the run started.
    pub(crate) source: SaveTarget,
    pub(crate) revision: u64,
    /// Its files read again, if the run wrote any of its three and it had no unsaved
    /// changes then.
    pub(crate) ws: Option<Box<Workspace>>,
    /// Whether the run wrote any of its three files (else only its Highlights).
    pub(crate) files: bool,
    /// Its Highlights read again, edits or not (what they read as, and the files): its
    /// Highlights edits are rebased on them.
    pub(crate) highlights: (HighlightsRead, FileSet),
}

/// The open session as a copy starts, to read it again afterwards if the run
/// writes its files.
pub(crate) struct OpenAtStart {
    pub(crate) source: SaveTarget,
    pub(crate) layout: Layout,
    pub(crate) revision: u64,
    pub(crate) clean: bool,
}

impl OpenAtStart {
    pub(super) fn of(ws: &Option<Workspace>) -> Option<OpenAtStart> {
        let w = ws.as_ref()?;
        let s = &w.session;
        Some(OpenAtStart { source: s.source.clone(), layout: w.layout.clone(), revision: s.revision(), clean: s.dirty().is_empty() })
    }

    /// After the run: `None` if it wrote none of the session's files (its Highlights
    /// included). Its Highlights are always read again; its files only if the run wrote
    /// one and it had no unsaved changes.
    pub(super) fn after(self, fs: &dyn Fs, result: &Result<Report, Refusal>) -> Option<Reread> {
        let rep = result.as_ref().ok().filter(|r| wrote_to(r, &self.source, &self.layout))?;
        let files = written_kinds(rep, &self.source, &self.layout).iter().any(|k| k.single().is_some());
        let ws = (files && self.clean).then(|| Box::new(Workspace::load(fs, self.layout.clone(), self.source.clone())));
        let highlights = match &ws {
            Some(w) => w.session.highlights_base(),
            None => read_highlights(fs, &self.layout, &self.source),
        };
        Some(Reread { source: self.source, revision: self.revision, ws, files, highlights })
    }
}

/// Whether `rep` says it wrote (or removed) a file of `source`: its game folder, or the
/// folder (such as a copy in `current/`) it was opened from, its `Highlights/` included.
pub(super) fn wrote_to(rep: &Report, source: &SaveTarget, l: &Layout) -> bool {
    rep.lines.iter().any(|x| wrote_line_to(x, source, l))
}

/// Whether the line `x` says a file of `source` was written or removed (see [`wrote_to`]).
pub(super) fn wrote_line_to(x: &osrs_sync::ReportLine, source: &SaveTarget, l: &Layout) -> bool {
    let Some(Subject::Copied { to, .. } | Subject::Created { to, .. } | Subject::FileRemoved(to)) = &x.subject else { return false };
    match (to, source) {
        (End::Game { account, .. }, SaveTarget::Game(g)) => account == g,
        (End::Game { account, .. }, SaveTarget::Folder { dir, .. }) => account.base(l).as_deref() == Some(dir.as_path()),
        (End::Copy { path, .. } | End::File(path), SaveTarget::Folder { dir, .. }) => {
            let Shape::Folder { dir: highlights, .. } = Kind::Highlights.shape() else { return false };
            path.parent().is_some_and(|p| p == dir || p == dir.join(highlights))
        }
        _ => false,
    }
}

/// Adds the failed line of `kept` to `run`'s report (logged without the account's name).
pub(super) fn fail_in(run: &mut Run, kept: super::poll::Kept) {
    if let Ok(rep) = &mut run.result {
        rep.fail_private(kept.shown, &kept.logged);
    }
}

/// A run that failed without a report of its own (the job panicked or vanished, or a
/// backup listing failed). `label` is the job's busy label, e.g. "Saving…", or a title.
pub(super) fn failed_run(label: &str, text: String) -> Run {
    let mut report = Report::default();
    report.fail(text);
    run_of(label, report)
}

/// [`failed_run`] whose `text` may hold what the user typed: `logged` is logged instead.
fn failed_run_private(label: &str, text: String, logged: &str) -> Run {
    let mut report = Report::default();
    report.fail_private(text, logged);
    run_of(label, report)
}

fn run_of(label: &str, report: Report) -> Run {
    let title = label.trim_end_matches('…').to_string();
    Run { title, at: stamp(), base: PathBuf::new(), result: Ok(report) }
}

/// When a run finished, as Results shows it: local time, "17 Dec 12:58:04" (`when_stamp`,
/// with the seconds: runs a moment apart stay apart).
pub(super) fn stamp() -> String {
    let now = chrono::Utc::now();
    when_stamp(now, now, &chrono::Local, true)
}

/// `w`'s files read again from disk.
pub(super) fn reread(fs: &dyn Fs, w: &Workspace) -> Box<Workspace> {
    Box::new(Workspace::load(fs, w.layout.clone(), w.session.source.clone()))
}

/// Saves `w`, and reads it back from disk if every write succeeded (an old backup that
/// retention could not delete afterwards is a failed line, not a failed save): its three
/// files and its Highlights, none of them "saved" unless written. Then its edits are on
/// disk, so their draft goes (here, so it goes even if the app never sees the result).
/// `at` is the instant it runs at (its backups are named by it). It gives the files it
/// wrote and their bytes (a save that failed on some: those it did write are what is on
/// disk now).
pub(super) fn save_run(fs: &dyn Fs, w: &Workspace, title: String, drafts: &Keeper, at: chrono::DateTime<chrono::Utc>) -> SaveRun {
    #[cfg(test)]
    SAVED_WITH_UNDO.lock().unwrap_or_else(|e| e.into_inner()).push((w.session.revision(), w.session.can_undo()));
    let result = w.session.save(fs, &w.layout, at).map_err(Refusal::from);
    let written = match &result {
        Ok(r) => {
            let names = written_names(r, &w.session.source, &w.layout);
            let files = w.session.encode().unwrap_or_default().into_iter().map(|(k, d)| (RelName::of(k), d));
            let sent = files.chain(w.session.highlight_files());
            sent.filter(|(n, _)| names.contains(n)).collect()
        }
        Err(_) => Vec::new(),
    };
    let reloaded = match &result {
        Ok(r) if r.op_failures() == 0 => {
            drafts.saved(&w.session.source, w.session.revision());
            Some(reread(fs, w))
        }
        _ => None,
    };
    SaveRun { run: Run { title, at: stamp(), base: w.layout.sync_dir.clone(), result }, reloaded, written, hl_base: w.session.highlights_base() }
}

/// What [`save_run`] did: its run, the session read back (every write succeeded), and the
/// files it wrote with their bytes, by their names in the source.
pub(crate) struct SaveRun {
    pub(crate) run: Run,
    pub(crate) reloaded: Option<Box<Workspace>>,
    pub(crate) written: Vec<(RelName, Vec<u8>)>,
    /// The Highlights its edits were made over (see `Saved::hl_base`).
    pub(crate) hl_base: (HighlightsRead, FileSet),
}

/// The files `rep`, a save's report, says it wrote to `source`'s own files, by their
/// names in it: a game file's own name, and a file of a folder named from that folder
/// (`Highlights/x` for one in its `Highlights/`, as for a game folder), each once.
pub(super) fn written_names(rep: &Report, source: &SaveTarget, l: &Layout) -> Vec<RelName> {
    let mut names: Vec<RelName> = Vec::new();
    for x in rep.lines.iter().filter(|x| wrote_line_to(x, source, l)) {
        let Some(Subject::Copied { to, .. } | Subject::Created { to, .. }) = &x.subject else { continue };
        let name = match (to, source) {
            (End::Game { name, .. }, _) => Some(name.clone()),
            (End::Copy { path, .. } | End::File(path), SaveTarget::Folder { dir, .. }) => {
                let rel = path.strip_prefix(dir).ok().map(|r| r.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/"));
                rel.as_deref().and_then(RelName::new)
            }
            _ => None,
        };
        if let Some(n) = name.filter(|n| !names.contains(n)) {
            names.push(n);
        }
    }
    names
}

/// The kinds `rep`, a save's report, says it wrote to `source`'s own files: each file's
/// kind found by its name in the source (see [`written_names`]).
pub(super) fn written_kinds(rep: &Report, source: &SaveTarget, l: &Layout) -> Vec<Kind> {
    let mut kinds: Vec<Kind> = Vec::new();
    for k in written_names(rep, source, l).iter().filter_map(Kind::owning) {
        if !kinds.contains(&k) {
            kinds.push(k);
        }
    }
    kinds
}

/// The backups a save made of the game files it wrote over (its restore point): of its
/// snapshot (every game file of the account), the backups of the kinds it wrote to the
/// game. The others stay as the game has them.
pub(super) fn game_backups(rep: &Report) -> Vec<PathBuf> {
    let written: Vec<String> = rep
        .lines
        .iter()
        .filter_map(|x| match &x.subject {
            Some(Subject::Copied { to: to @ End::Game { .. }, .. }) => Some(to.name()),
            _ => None,
        })
        .collect();
    let name_of = |p: &PathBuf| osrs_sync::parse_backup_path(p).map(|b| b.1);
    rep.lines
        .iter()
        .filter_map(|x| match &x.subject {
            Some(Subject::Backup(p) | Subject::BackupThere(p)) if name_of(p).is_some_and(|n| written.iter().any(|w| w == n.as_str())) => Some(p.clone()),
            _ => None,
        })
        .collect()
}

/// Runs "Copy settings to other accounts": refused while the game runs; `from`'s copy
/// refreshed from its game files (`pull_account`; not for a source with no game folder
/// on this device, `from_copy`, whose copy is pushed as it is), and only if that went
/// through, its files of `kinds` written to `to` (the PC client's accounts for PC
/// targets). One report for both steps; a refusal or a failure of the first stops it there. A game file in a version
/// bankstander doesn't know is read or written over only when `ok` allows it (see
/// `osrs_sync::Versions::check`).
pub(super) fn sync_op(fs: &dyn Fs, l: &Layout, op: SyncOp, at: chrono::DateTime<chrono::Utc>, ok: &osrs_sync::Versions) -> Result<Report, Refused> {
    let SyncOp::Copy { from, to, kinds, from_copy } = op;
    // Without root the steps refuse themselves (`NoRoot`).
    if let Err(Refused::GameRunning) = osrs_sync::check_closed(fs) {
        return Err(Refused::GameRunning);
    }
    // Only the kinds copied are pulled (the three files always): an unticked Highlights is
    // never read.
    let mut rep = if from_copy { Report::default() } else { osrs_sync::pull_account_kinds(fs, l, &from, &kinds, at)? };
    if rep.op_failures() > 0 {
        return Ok(rep);
    }
    let src = PushSource::From(from.clone());
    // The targets are this device's accounts: the PC client's, or the phone's.
    let pc = to.first().map_or(from.place, |t| t.place) == Place::Pc;
    let pushed = if pc { osrs_sync::push_pc(fs, l, &src, &to, &kinds, at, ok) } else { osrs_sync::push(fs, l, &src, &to, &kinds, at, ok) }?;
    rep.append(pushed);
    Ok(rep)
}

/// The finished "Refresh fonts" run: one line per built face, or the error.
pub(super) fn fonts_job(dir: PathBuf, result: Result<Vec<(Face, Vec<u8>)>, fonts::RefreshError>) -> Job {
    let mut report = Report::default();
    match &result {
        Ok(built) => {
            for (face, ttf) in built {
                let text = format!("Built {}.ttf ({} KB)", face.file_stem(), ttf.len().div_ceil(1024));
                report.ok(text);
            }
        }
        Err(e) => {
            report.fail(e.message.clone());
            let after = if e.kept {
                "The current fonts are kept; Refresh fonts tries again."
            } else {
                "Some font files were already replaced; the fonts in use are unchanged until a restart. Refresh again."
            };
            report.ok(after);
        }
    }
    Job::Fonts(Run { title: "Refresh fonts".into(), at: stamp(), base: dir, result: Ok(report) }, result.ok())
}

/// The one job slot, and the quiet disk read beside it.
#[derive(Default)]
pub(crate) struct JobSlot {
    /// The running job and its busy label ("Saving…").
    pub(crate) job: Option<(String, Receiver<Job>)>,
    /// The quiet disk read on coming back (see [`Controller::check_disk`]): beside
    /// `job`, not counted as busy (no strip; Save stays ready). Any job that starts drops
    /// it.
    pub(crate) quiet: Option<Receiver<Job>>,
}

/// The Results log: the last runs, newest first.
#[derive(Default)]
pub(crate) struct Results {
    pub(crate) runs: Vec<Run>,
    /// A run just finished: scroll its result into view.
    pub(crate) scroll: bool,
    /// What failed in runs added since Results was last shown open (a refusal counts
    /// one): its closed header says so, whether or not the run was scrolled to.
    pub(crate) unseen: usize,
}

impl Results {
    /// Adds `run` as the newest (the oldest beyond [`LOG_LEN`] go); `scroll` brings it into
    /// view.
    pub(super) fn push(&mut self, run: Run, scroll: bool) {
        // One line per finished run: what it wrote (V-6).
        log::info!("{}", super::report::run_log_line(&run));
        self.unseen += match &run.result {
            Ok(rep) => rep.failures,
            Err(_) => 1,
        };
        self.runs.insert(0, run);
        self.runs.truncate(LOG_LEN);
        self.scroll |= scroll;
    }
}

impl Controller {
    /// Runs `f` as the one job. Only when none runs: a job started over another
    /// would drop that one's result. It drops the quiet disk read, if one runs.
    pub(super) fn start(&mut self, label: &str, f: impl FnOnce(&dyn Fs) -> Job + Send + 'static) {
        debug_assert!(self.jobs.job.is_none(), "a job started over {:?}", self.jobs.job.as_ref().map(|j| &j.0));
        self.error = None;
        #[cfg(not(target_os = "android"))]
        {
            self.sync_dir_note = None;
        }
        let rx = self.spawn_job(label, f);
        self.set_job(label, rx);
    }

    /// Fills the one job slot with `rx`, labelled `label`, dropping the quiet disk read:
    /// any job that starts, Save included, runs its own check.
    pub(super) fn set_job(&mut self, label: &str, rx: Receiver<Job>) {
        self.jobs.quiet = None;
        self.jobs.job = Some((label.to_string(), rx));
    }

    /// Runs `f` on a thread with the controller's files, counted as a running file operation;
    /// a panic is a failed run titled `label`.
    pub(super) fn spawn_job(&self, label: &str, f: impl FnOnce(&dyn Fs) -> Job + Send + 'static) -> Receiver<Job> {
        let maker = self.fs.clone();
        let title = label.to_string();
        // Results shows the message; the log doesn't (it may quote the user's text).
        let on_panic = move |m: String| {
            Job::Ran(failed_run_private(&title, format!("Stopped with an error: {m}"), &panic_for_log(&m, PANIC_TEXT_LOGGED)), None)
        };
        let running = Running::start();
        let job = move || {
            let _running = running;
            let fs = maker.make();
            let job = f(fs.as_ref());
            // Ending the root shell (it may take up to half a second) is not the job's:
            // the result goes first.
            std::thread::spawn(move || drop(fs));
            job
        };
        spawn(&self.repaint, job, on_panic)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A save's written kinds are found by each written file's name: those of the saved
    /// account's game folder only, a name of no kind (a file in a folder no kind has)
    /// none, each kind once.
    #[test]
    fn written_kinds_found_by_name() {
        let l = Layout::android_default();
        let (a, other) = (AccountId::fixture(Place::U0), AccountId::fixture(Place::U10));
        let rel = |s: &str| RelName::new(s).unwrap();
        let line = |ok: bool, subject: Subject| osrs_sync::ReportLine { ok, text: String::new(), subject: Some(subject) };
        let game = |acc: &AccountId, name: &str| End::Game { account: acc.clone(), name: rel(name) };
        let edited = |name: &str| End::Edited(name.into());
        let mut rep = Report::default();
        rep.lines.push(line(true, Subject::Copied { from: edited("preferences2.dat"), to: game(&a, "preferences2.dat") }));
        rep.lines.push(line(true, Subject::Created { from: edited("entryswaps.dat"), to: game(&a, "entryswaps.dat") }));
        rep.lines.push(line(true, Subject::Copied { from: edited("entryswapsalt.dat"), to: game(&other, "entryswapsalt.dat") }));
        rep.lines.push(line(true, Subject::Copied { from: edited("x.json"), to: game(&a, "Tst/x.json") }));
        rep.lines.push(line(true, Subject::Copied { from: edited("entryswaps.dat"), to: game(&a, "entryswaps.dat") }));
        let kinds = written_kinds(&rep, &SaveTarget::Game(a.clone()), &l);
        assert_eq!(kinds, [Kind::File(FileKind::Preferences2), Kind::File(FileKind::EntrySwaps)]);
        assert!(written_kinds(&rep, &SaveTarget::Game(AccountId::new(Place::U0, "1")), &l).is_empty(), "another account's game folder");
    }

    /// A save into an opened folder (an account's copy in `current/`, or any folder) that
    /// writes `<dir>/Highlights/x` wrote the Highlights, named from the folder as a game
    /// folder's file is; a file beside the three files is its own kind.
    #[test]
    fn written_kinds_sees_opened_folder_highlights() {
        let l = Layout::android_default();
        let a = AccountId::fixture(Place::U0);
        let line = |subject: Subject| osrs_sync::ReportLine { ok: true, text: String::new(), subject: Some(subject) };
        for source in [SaveTarget::current(&l, &a), SaveTarget::Folder { dir: PathBuf::from("/out"), backup_dir: PathBuf::from("/bk") }] {
            let SaveTarget::Folder { dir, .. } = &source else { unreachable!() };
            let mut rep = Report::default();
            rep.lines.push(line(Subject::Copied { from: End::Edited("Highlights/groups_hl.json".into()), to: End::File(dir.join("Highlights").join("groups_hl.json")) }));
            assert_eq!(written_kinds(&rep, &source, &l), [Kind::Highlights], "{dir:?}");
            assert_eq!(written_names(&rep, &source, &l), [RelName::new("Highlights/groups_hl.json").unwrap()]);
            rep.lines.push(line(Subject::Created { from: End::Edited("entryswaps.dat".into()), to: End::File(dir.join("entryswaps.dat")) }));
            assert_eq!(written_kinds(&rep, &source, &l), [Kind::Highlights, Kind::File(FileKind::EntrySwaps)]);
        }
        // A copy's file as a Copy's refresh writes it (`End::Copy`).
        let source = SaveTarget::current(&l, &a);
        let mut rep = Report::default();
        rep.lines.push(line(Subject::Copied { from: End::Edited("x".into()), to: End::Copy { account: a.clone(), path: l.current_copies(&a).join("Highlights").join("50_50_thl.json") } }));
        assert_eq!(written_kinds(&rep, &source, &l), [Kind::Highlights]);
    }

    /// A file written in the `Highlights/` folder of the open folder (an account's copy,
    /// refreshed by a Copy or a pull) is written to it, as one beside its three files is;
    /// one in another folder of it, or another account's, is not.
    #[test]
    fn wrote_line_to_sees_highlights_in_copy() {
        let l = Layout::android_default();
        let a = AccountId::fixture(Place::U0);
        let dir = l.current_copies(&a);
        let source = SaveTarget::current(&l, &a);
        let line = |to: End| osrs_sync::ReportLine { ok: true, text: String::new(), subject: Some(Subject::Copied { from: End::Edited("x".into()), to }) };
        let copy = |path: PathBuf| line(End::Copy { account: a.clone(), path });
        assert!(wrote_line_to(&copy(dir.join("entryswaps.dat")), &source, &l), "beside the three files");
        assert!(wrote_line_to(&copy(dir.join("Highlights").join("groups_hl.json")), &source, &l), "in its Highlights");
        assert!(wrote_line_to(&line(End::File(dir.join("Highlights").join("50_50_thl.json"))), &source, &l), "in its Highlights");
        assert!(!wrote_line_to(&copy(dir.join("Other").join("groups_hl.json")), &source, &l), "another folder of it");
        let other = l.current_copies(&AccountId::fixture(Place::U10));
        assert!(!wrote_line_to(&copy(other.join("Highlights").join("groups_hl.json")), &source, &l), "another account's copy");
        // The game folder's own Highlights, by its name (as before).
        let game = |name: &str| line(End::Game { account: a.clone(), name: RelName::new(name).unwrap() });
        assert!(wrote_line_to(&game("Highlights/groups_hl.json"), &SaveTarget::Game(a.clone()), &l));
    }
}
