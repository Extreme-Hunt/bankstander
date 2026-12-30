//! What the user's file operations cost on the phone, counted: every `Fs` call a job
//! makes is one root command there, and every job one root shell (one `su`). Pinned so a
//! change that adds round trips shows. The setup is the phone's: four accounts (two per
//! profile), copies in `current/`, old backups pruned to the last 10; and one with 250
//! backup sets of each account, to show the cost does not grow with them.

use super::*;
use osrs_sync::{retention, Counting};
use std::collections::BTreeMap;

const MAIN: &str = "Test Main · Personal";

/// The four accounts' game files, their copies and sync records (as a copy leaves them),
/// 12 older backups of each of their files, pruned to "the last 10". Counted.
fn perf_fs() -> (Arc<Counting<MemFs>>, Layout) {
    let (fs, l) = perf_fs_with(12);
    let rep = retention::apply(&fs.inner, &l, retention::Keep::Last(10), &[]).unwrap();
    assert_eq!(rep.op_failures(), 0, "{rep:?}");
    (fs, l)
}

/// As [`perf_fs`], with `sets` older backup sets of each account (one a day from 1 January
/// 2025, never pruned: Keep backups is "Forever", the default). Counted.
fn perf_fs_with(sets: u32) -> (Arc<Counting<MemFs>>, Layout) {
    let fs = MemFs::new();
    let l = Layout::android_default();
    for (a, name) in four() {
        fs.put(&game_file(&l, &a, FileKind::Preferences2), &prefs_named(name));
        fs.put(&game_file(&l, &a, FileKind::EntrySwaps), SWAPS);
    }
    fs.put(&game_file(&l, &AccountId::fixture(Place::U0), FileKind::EntrySwapsAlt), SWAPS_ALT);
    let at = chrono::NaiveDate::from_ymd_opt(2026, 12, 1).unwrap().and_hms_opt(9, 0, 0).unwrap().and_utc();
    crate::test_support::pull_every(&fs, &l, at);
    let first = chrono::NaiveDate::from_ymd_opt(2025, 1, 1).unwrap();
    assert!(first + chrono::Days::new(u64::from(sets)) < at.date_naive(), "all older than the pull's");
    for (a, _) in four() {
        for n in 0..sets {
            let day = (first + chrono::Days::new(u64::from(n))).format("%Y-%m-%d");
            for k in FileKind::ALL {
                fs.put(&backup_file(&l, &a, &format!("{day}_09-00-00Z/{}", k.file_name())), format!("old {n}").as_bytes());
            }
        }
    }
    (Arc::new(Counting::new(fs)), l)
}

/// The phone's Accounts screen on `fs`, after its first account read.
fn phone_counted(tag: &str, fs: Arc<Counting<MemFs>>, l: Layout) -> AppHarness {
    let mut h = harness(tag, vec2(412.0, 915.0));
    let a = h.state_mut().as_mut().unwrap();
    a.ctl.set_phone_for_test();
    a.ctl.use_shared_fs_for_test(fs, l);
    a.ctl.refresh_accounts();
    wait_idle(&mut h);
    h
}

/// What `f` cost, until every job it started is done: jobs (root shells), root commands
/// (all `Fs` calls), and those by kind.
struct Cost {
    jobs: usize,
    cmds: usize,
    writes: usize,
    by: BTreeMap<&'static str, usize>,
}

impl std::fmt::Display for Cost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "jobs={} cmds={} writes={} {:?}", self.jobs, self.cmds, self.writes, self.by)
    }
}

fn cost(h: &mut AppHarness, c: &Counting<MemFs>, f: impl FnOnce(&mut AppHarness)) -> Cost {
    wait_idle(h);
    // A settings change made before (the account opened last) is written by its own
    // thread a moment later: written now, so it is not counted as `f`'s.
    app(h).ctl.flush_settings();
    let jobs = app(h).ctl.jobs_made_for_test();
    c.reset();
    f(h);
    wait_idle(h);
    let by = c.calls();
    Cost { jobs: app(h).ctl.jobs_made_for_test() - jobs, cmds: c.total(), writes: c.of("write"), by }
}

/// The Refresh button (and the start): one job, its commands.
#[test]
fn refresh_cost() {
    let (fs, l) = perf_fs();
    let mut h = phone_counted("perf-refresh", fs.clone(), l);
    let got = cost(&mut h, &fs, |h| {
        h.state_mut().as_mut().unwrap().ctl.refresh_accounts();
    });
    eprintln!("PERF refresh: {got}");
    assert_eq!(got.jobs, 1, "{got}");
    assert_eq!(got.cmds, REFRESH_CMDS, "{got}");
}

/// Save of one edited file: the disk check, the save and the status it changed.
#[test]
fn save_cost() {
    let (fs, l) = perf_fs();
    let mut h = phone_counted("perf-save", fs.clone(), l);
    open_game(&mut h, "Test Main · Personal");
    let got = cost(&mut h, &fs, |h| {
        let s = &mut h.state_mut().as_mut().unwrap().ws.as_mut().unwrap().session;
        crate::test_support::edit_swaps(s, false, |f| {
            f.lines.remove(0);
        });
        show(h, Screen::Swaps);
        press_button(h, "Save");
    });
    eprintln!("PERF save, 1 file: {got}");
    assert_eq!(app(&h).ws.as_ref().unwrap().session.changes(), 0, "saved");
    assert_eq!(got.jobs, SAVE_JOBS, "{got}");
    assert_eq!(got.cmds, SAVE_CMDS, "{got}");
}

/// Save of one edited Highlights file (a tag), alone and with an edited swaps file: the
/// disk check, the save (the snapshot, the game file and its copy, the Highlights record)
/// and the status it changed, in the same one job as a save of one file. The account has
/// a Highlights file already (its folder there).
#[test]
fn save_highlights_cost() {
    let run = |with_swaps: bool| {
        let (fs, l) = perf_fs();
        let main = AccountId::fixture(Place::U0);
        let groups = format!("{}/Highlights/groups_hl.json", main.base(&l).unwrap().to_string_lossy().replace('\\', "/"));
        fs.inner.put(&groups, br#"{"6":["2|Zz Game||||||||||"]}"#);
        let mut h = phone_counted(if with_swaps { "perf-save-hl-swaps" } else { "perf-save-hl" }, fs.clone(), l);
        open_game(&mut h, "Test Main · Personal");
        let got = cost(&mut h, &fs, |h| {
            let s = &mut h.state_mut().as_mut().unwrap().ws.as_mut().unwrap().session;
            assert_eq!(s.tag_all("Testwick Clerk", &["Talk-to"]), Ok(true));
            if with_swaps {
                crate::test_support::edit_swaps(s, false, |f| {
                    f.lines.remove(0);
                });
            }
            show(h, Screen::Swaps);
            press_button(h, "Save");
        });
        assert_eq!(app(&h).ws.as_ref().unwrap().session.changes(), 0, "saved");
        assert!(fs.inner.get(&groups).is_some_and(|d| String::from_utf8_lossy(&d).contains("Testwick Clerk")));
        got
    };
    let alone = run(false);
    eprintln!("PERF save, 1 Highlights file: {alone}");
    assert_eq!(alone.jobs, SAVE_JOBS, "{alone}");
    assert_eq!(alone.cmds, SAVE_HL_CMDS, "{alone}");
    let both = run(true);
    eprintln!("PERF save, swaps and 1 Highlights file: {both}");
    assert_eq!(both.jobs, SAVE_JOBS, "{both}");
    assert_eq!(both.cmds, SAVE_BOTH_CMDS, "{both}");
}

/// Save of one edited Highlights file (a tag) on an account with 30 region files of tile
/// markers besides: the disk check reads them in its one batch, and the snapshot backs
/// each up (a write each, as any file of the set); nothing else grows with them.
#[test]
fn save_highlights_many_regions_cost() {
    let (fs, l) = perf_fs();
    let main = AccountId::fixture(Place::U0);
    let dir = format!("{}/Highlights", main.base(&l).unwrap().to_string_lossy().replace('\\', "/"));
    fs.inner.put(&format!("{dir}/groups_hl.json"), br#"{"6":["2|Zz Game||||||||||"]}"#);
    for i in 0..30 {
        fs.inner.put(&format!("{dir}/{}_50_thl.json", 20 + i), br#"{"6":["0,1,1","1,2,2"]}"#);
    }
    let mut h = phone_counted("perf-save-hl-regions", fs.clone(), l);
    open_game(&mut h, "Test Main · Personal");
    let got = cost(&mut h, &fs, |h| {
        let s = &mut h.state_mut().as_mut().unwrap().ws.as_mut().unwrap().session;
        assert_eq!(s.tag_all("Testwick Clerk", &["Talk-to"]), Ok(true));
        show(h, Screen::Swaps);
        press_button(h, "Save");
    });
    eprintln!("PERF save, 1 Highlights file of 31: {got}");
    assert_eq!(app(&h).ws.as_ref().unwrap().session.changes(), 0, "saved");
    assert_eq!(got.jobs, SAVE_JOBS, "{got}");
    assert_eq!(got.cmds, SAVE_HL_REGIONS_CMDS, "{got}");
}

/// Opening an account, and the quiet disk check on coming back: each reads its
/// Highlights with its three files, and costs the same with Highlights files as with none
/// (the folder listed, then its files read in the batch with the three).
#[test]
fn open_and_return_check_cost() {
    let run = |with_files: bool| {
        let (fs, l) = perf_fs();
        if with_files {
            let dir = game_file(&l, &AccountId::fixture(Place::U0), FileKind::EntrySwaps).replace("entryswaps.dat", "Highlights");
            fs.inner.put(&format!("{dir}/groups_hl.json"), br#"{"6":["2|Banker||||||||||"]}"#);
            for r in ["50_50", "50_51", "51_50"] {
                fs.inner.put(&format!("{dir}/{r}_thl.json"), br#"{"6":["0,1,1"]}"#);
            }
        }
        let mut h = phone_counted(&format!("perf-open-{with_files}"), fs.clone(), l);
        let open = cost(&mut h, &fs, |h| open_game(h, MAIN));
        let check = cost(&mut h, &fs, |h| {
            let a = h.state_mut().as_mut().unwrap();
            a.ctl.check_disk(&mut a.ws, false);
        });
        let markers = match &*app(&h).ws.as_ref().unwrap().session.highlights() {
            crate::session::HighlightsRead::Read(x) => x.markers.len(),
            crate::session::HighlightsRead::Unreadable(why) => panic!("{why}"),
        };
        assert_eq!(markers, if with_files { 3 } else { 0 });
        (open, check)
    };
    let (open, check) = run(false);
    eprintln!("PERF open: {open}");
    eprintln!("PERF return check: {check}");
    assert_eq!((open.jobs, open.cmds), (OPEN_JOBS, OPEN_CMDS), "{open}");
    assert_eq!((check.jobs, check.cmds), (1, CHECK_CMDS), "{check}");
    let (open_hl, check_hl) = run(true);
    eprintln!("PERF open, 4 Highlights files: {open_hl}");
    eprintln!("PERF return check, 4 Highlights files: {check_hl}");
    // The account read beside the open checks the Highlights files it lists (one batch,
    // none without a file: Task 3.4), the open's own read the same.
    assert_eq!((open_hl.cmds, check_hl.cmds), (open.cmds + 1, check.cmds), "with Highlights files: {open_hl}; {check_hl}");
    assert_eq!(open_hl.by.get("stat_many").copied(), open.by.get("stat_many").map(|n| n + 1), "{open_hl}");
}

/// Copy settings from an account whose game files changed since its last copy to one
/// other account, from the Copy dialog's Next to the finished copy.
#[test]
fn copy_cost() {
    let (fs, l) = perf_fs();
    let main = AccountId::fixture(Place::U0);
    fs.inner.put(&game_file(&l, &main, FileKind::EntrySwaps), SWAPS_ALT);
    let mut h = phone_counted("perf-copy", fs.clone(), l.clone());
    let got = cost(&mut h, &fs, |h| copy_to(h, "Test Main · Personal", &["Test Alt · Work"]));
    eprintln!("PERF copy A to 1: {got}");
    // (Keep backups: the last 10 may add "; N older backups removed".)
    assert!(h.query_by_label_contains("Copied to 1 account").is_some(), "the toast");
    // What the copy changed is shown as an account read would show it.
    let alt = AccountId::fixture(Place::U10);
    let acc = &app(&h).ctl.accounts;
    let newest = |a: &AccountId| osrs_sync::list_backups(&fs.inner, &l, a).first().map(|s| s.at);
    for a in [&main, &alt] {
        assert_eq!(acc.last_backup.get(a).copied(), newest(a), "{a:?}");
        assert!(acc.backups.contains(a) && acc.copies.contains(a), "{a:?}");
    }
    let row = acc.status.iter().find(|r| r.account == alt && r.kind == FileKind::EntrySwaps.into()).unwrap();
    assert_eq!(row.info.as_ref().unwrap()[0].1.size, SWAPS_ALT.len() as u64, "the target's new file");
    assert_eq!(got.jobs, COPY_JOBS, "{got}");
    assert_eq!(got.cmds, COPY_CMDS, "{got}");
}

/// A Copy from an account whose game Highlights changed since its last copy, while that
/// account's copy is open with unsaved edits: its Highlights read again after the copy
/// (the edits stay). Compared with the same Copy with nothing open.
#[test]
fn copy_into_edited_open_copy_cost() {
    let run = |open: bool| {
        let (fs, l) = perf_fs();
        let main = AccountId::fixture(Place::U0);
        let mut h = phone_counted(&format!("perf-copy-open-{open}"), fs.clone(), l.clone());
        if open {
            open_copy_folder(&mut h, &l, &main);
            let s = &mut h.state_mut().as_mut().unwrap().ws.as_mut().unwrap().session;
            crate::test_support::edit_prefs(s, crate::session::Area::GroundItems, |p| p.hidden_ground_items_mut().push("Unsaved test".into()));
            h.run_steps(2);
        }
        let dir = game_file(&l, &main, FileKind::EntrySwaps).replace("entryswaps.dat", "Highlights");
        fs.inner.put(&format!("{dir}/groups_hl.json"), br#"{"6":["2|Banker||||||||||"]}"#);
        for r in ["50_50", "50_51", "51_50"] {
            fs.inner.put(&format!("{dir}/{r}_thl.json"), br#"{"6":["0,1,1"]}"#);
        }
        let got = cost(&mut h, &fs, |h| {
            open_copy(h, MAIN);
            copy_next(h, &["Test Alt · Work"]);
            press_last(h, if open { "Copy without them" } else { "Copy" });
        });
        assert!(h.query_by_label_contains("Copied to 1 account").is_some(), "the toast");
        if open {
            let w = app(&h).ws.as_ref().unwrap();
            assert!(matches!(&*w.session.highlights(), crate::session::HighlightsRead::Read(x) if x.markers.len() == 3), "{:?}", w.session.highlights());
            assert!(!w.session.dirty().is_empty(), "the edits stay");
        }
        got
    };
    let shut = run(false);
    let open = run(true);
    eprintln!("PERF copy A to 1, Highlights changed: {shut}");
    eprintln!("PERF copy A to 1, Highlights changed, its copy open and edited: {open}");
    assert_eq!((open.jobs, open.cmds), (shut.jobs, shut.cmds + COPY_OPEN_EXTRA_CMDS), "{shut}; {open}");
}

/// ⋯ "Back up now" on a card: one job; every game file read once, one set written.
#[test]
fn back_up_now_cost() {
    let (fs, l) = perf_fs();
    let mut h = phone_counted("perf-back-up", fs.clone(), l);
    let got = cost(&mut h, &fs, |h| more(h, MAIN, "Back up now"));
    eprintln!("PERF back up now: {got}");
    assert!(h.query_by_label_contains("Backed up (3 files)").is_some(), "the toast");
    assert_eq!(got.jobs, BACKUP_JOBS, "{got}");
    assert_eq!(got.cmds, BACKUP_CMDS, "{got}");
}

/// Restore of the newest set, all its files ticked, from the Restore button: the
/// snapshot of the game's files first, then the files put back.
#[test]
fn restore_cost() {
    let (fs, l) = perf_fs();
    let main = AccountId::fixture(Place::U0);
    let mut h = phone_counted("perf-restore", fs.clone(), l.clone());
    // A set of the game's files (the fixture's older ones are not game files), then the
    // game changes, so the restore has something to put back.
    more(&mut h, MAIN, "Back up now");
    wait_idle(&mut h);
    app(&h).ctl.next_second_for_test();
    fs.inner.put(&game_file(&l, &main, FileKind::EntrySwaps), SWAPS_ALT);
    more(&mut h, MAIN, "Backups\u{2026}");
    wait_idle(&mut h);
    h.run_steps(2);
    let newest = h.query_all_by(|n| n.label().is_some_and(|l| l.starts_with("Restore from "))).filter_map(|n| n.accesskit_node().label()).next().unwrap();
    press_label(&mut h, &newest);
    h.run_steps(3);
    let got = cost(&mut h, &fs, |h| press_last(h, "Restore"));
    eprintln!("PERF restore, 3 files: {got}");
    assert!(h.query_by_label_contains(&format!("Restored {MAIN} from ")).is_some(), "the toast");
    assert_eq!(fs.inner.get(&game_file(&l, &main, FileKind::EntrySwaps)).unwrap(), SWAPS, "put back");
    assert_eq!(got.jobs, RESTORE_JOBS, "{got}");
    assert_eq!(got.cmds, RESTORE_CMDS, "{got}");
}

/// Opening the Backups list: one job, its listing and the game's files (read once, in one
/// batch, for "same as now"). A backup file is read only when its size is the game
/// file's, and only in the newest 20 sets, all in one batch: when every set's files have
/// the game files' sizes (the worst case), one command more, however many sets are kept.
#[test]
fn backups_list_cost() {
    let main = AccountId::fixture(Place::U0);
    let open = |sets: u32, same_size: bool| {
        let (fs, l) = perf_fs_with(sets);
        if same_size {
            // The sets' files are "old <n>" (the newest 20 of 250: "old 230" … "old 249"):
            // game files of that size, other bytes.
            for k in FileKind::ALL {
                fs.inner.put(&game_file(&l, &main, k), b"old xxx");
            }
        }
        let mut h = phone_counted(&format!("perf-list-{sets}-{same_size}"), fs.clone(), l);
        let got = cost(&mut h, &fs, |h| {
            more(h, MAIN, "Backups\u{2026}");
        });
        assert!(h.query_by_label(&format!("Backups of {MAIN}")).is_some(), "the list");
        got
    };
    let few = open(12, false);
    eprintln!("PERF backups list, 12 sets: {few}");
    assert_eq!((few.jobs, few.cmds), (1, LIST_CMDS), "{few}");
    let many = open(250, false);
    eprintln!("PERF backups list, 250 sets: {many}");
    assert_eq!((many.jobs, many.cmds, &many.by), (few.jobs, few.cmds, &few.by), "the same with 250 sets");
    let worst = open(250, true);
    eprintln!("PERF backups list, 250 sets, all the game files' sizes: {worst}");
    assert_eq!(worst.cmds, LIST_CMDS + 1, "{worst}");
}

/// What Refresh, Back up now and Save cost does not grow with the backups kept: with 250
/// sets of every account (Keep backups "Forever"), the same commands as with 12, and as
/// many writes.
#[test]
fn many_backups_cost_the_same() {
    let run = |sets: u32| {
        let (fs, l) = perf_fs_with(sets);
        let mut h = phone_counted(&format!("perf-many-{sets}"), fs.clone(), l);
        let refresh = cost(&mut h, &fs, |h| h.state_mut().as_mut().unwrap().ctl.refresh_accounts());
        let backup = cost(&mut h, &fs, |h| more(h, MAIN, "Back up now"));
        open_game(&mut h, MAIN);
        let save = cost(&mut h, &fs, |h| {
            let s = &mut h.state_mut().as_mut().unwrap().ws.as_mut().unwrap().session;
            crate::test_support::edit_swaps(s, false, |f| {
                f.lines.remove(0);
            });
            show(h, Screen::Swaps);
            press_button(h, "Save");
        });
        // None pruned: the old sets and the new ones.
        let kept = osrs_sync::list_backups(&fs.inner, &Layout::android_default(), &AccountId::fixture(Place::U0)).len();
        ([refresh, backup, save], kept - sets as usize)
    };
    let (few, new_few) = run(12);
    let (many, new_many) = run(250);
    assert_eq!(new_many, new_few, "nothing pruned");
    assert_eq!(new_few, 1, "Back up now's set (Save's snapshot holds the same bytes: none)");
    for ((what, f), m) in ["refresh", "back up now", "save"].iter().zip(&few).zip(&many) {
        eprintln!("PERF {what}, 250 backups: {m}");
        assert_eq!((m.jobs, m.cmds, m.writes, &m.by), (f.jobs, f.cmds, f.writes, &f.by), "{what}: 12 sets {f}, 250 sets {m}");
    }
}

// What each costs, exactly: a change either way shows, and the numbers here are updated
// with a line on why. Before the speed-ups (0a3ec8e): refresh 47 commands; save 3 jobs,
// 86 commands; copy 4 jobs, 175 commands. A game check empties the job's memory (nothing
// read before it may feed a backup), which costs a save 3 re-reads (26 before) and a copy
// 10 (70 before). A copy reads each game file it would write over for its version (one
// more read than the name check alone). A save checks the game before its disk check too
// (nothing is merged while it runs): one command more (29 before). Its snapshot backs up
// every game file of the account: two more reads for a save of one file (30 before).
// Before it brings the copy in line it reads the sync record, to back up a copy edited
// since its sync: one read more (32 before). Review round 3 pinned each exactly at what it
// cost then (the earlier ceilings, with slack: save 33, copy 81, refresh 18). A backup set
// is one folder (2026-12-18): the backups folder is listed with its set folders in one
// command (as one listing before), and a set costs two commands more, making its hidden
// temporary folder and renaming it to its name (what makes the set whole or absent); a
// prune of "the last 10" removes the folders it emptied, one command more (save 25,
// copy 63, back up now 17, restore 37 before). Highlights carried (Task 3.4), with none
// anywhere here, at most one command per batch: a status lists every account's
// Highlights folder in one batch (refresh 17 before); a snapshot lists the game's
// Highlights folder, and makes its temporary folder and the set's empty `Highlights/` in
// one command (`create_dir_with`), the newest set no longer read to compare; a pull
// lists the game's and the copy's Highlights folders in one batch, and reads both sync
// records in one; a push lists the target's and the copy's in one batch (save 28, copy
// 66, back up now 20, restore 40 before). With highlights files, see
// `osrs_sync::ops::tests::cost`. The list of backups is unchanged. The app's Copy carries
// Highlights (Task 3.5): its check before the confirm lists the source's game Highlights
// folder, to compare with the targets' (copy 69 before); the push's listing of the
// target's Highlights joins the batch with the copy's (no more commands). A restore reads
// the game files it writes over in one batch (restore 41 before). The open account's
// Highlights read (Task 4.2) on opening, on a disk check (coming back, or before a save)
// and on the read-back after a save: its folder listed, then its files read in one batch
// with the three game files, which were read one by one before (open 20, return check 3,
// save 28 before; the same with Highlights files as without).
const REFRESH_CMDS: usize = 18;
const OPEN_JOBS: usize = 3;
const OPEN_CMDS: usize = 19;
const CHECK_CMDS: usize = 2;
const SAVE_JOBS: usize = 1;
// A backup set's files are written in one batch (one root command per chunk of many,
// 2026-12-28): one command for the snapshot however many files it holds (save 27, save
// of Highlights 29, of both 32, of Highlights with 30 region files 60, copy 70, Back up
// now 20, restore 39 before).
const SAVE_CMDS: usize = 25;
// A save of Highlights edits (Task 5.4), its folder there: as a save of one file, with
// the copy's `Highlights/` checked before its file is written there (one `is_dir`); the
// Highlights record is its own file, written instead of `synced.txt`. With an edited
// swaps file too: that file's game write, copy write and `synced.txt` write besides.
const SAVE_HL_CMDS: usize = 26;
const SAVE_BOTH_CMDS: usize = 29;
// The same save with 30 region files besides: one more read batch: the read-back reads
// the other Highlights files again in one command (the game check before the write
// emptied the job's memory; with one file there was nothing else to read).
const SAVE_HL_REGIONS_CMDS: usize = 27;
const COPY_JOBS: usize = 2;
const COPY_CMDS: usize = 69;
// A Copy that writes the source's open, edited copy reads that copy's Highlights again
// (Task 4.2) beyond what the same Copy costs with nothing open.
const COPY_OPEN_EXTRA_CMDS: usize = 0;
const BACKUP_JOBS: usize = 1;
const BACKUP_CMDS: usize = 18;
const RESTORE_JOBS: usize = 1;
const RESTORE_CMDS: usize = 37;
// The Backups list (2026-12-22): its listing (one command for the folder and its sets),
// then the game's files, read once for "same as now" (a backup file is read only when its
// size is the game file's). Since Task 3.5: the game's Highlights folder listed, then its
// three files and every Highlights file read in one batch (`read_many`), and the backup
// files compared read in one batch too (4 before, and 3 more per set compared).
const LIST_CMDS: usize = 3;

// ---- The Highlights screen's frame (Task 4.3) --------------------------------------

/// What a frame of the Highlights screen may cost with 5,000 tile markers, against the
/// same screen with a handful: the rows are laid out only where they are in view and the
/// places grouped once for a read, so a big folder costs a frame about what a small one
/// does (a debug build's times; the margin absorbs a busy machine).
const HL_FRAME_FACTOR: f64 = 2.0;
const HL_FRAME_SLACK_MS: f64 = 8.0;
/// The most marker rows laid out in a frame (a 800 pt high list holds about 15).
const HL_ROWS_LAID_OUT: usize = 40;

/// `markers` tile markers spread over `files` region files, as the game writes them.
fn many_markers(markers: usize, files: usize) -> super::super::highlights_tests::Read {
    let per = markers.div_ceil(files);
    let mut out = Vec::new();
    let mut left = markers;
    for f in 0..files {
        let (rx, ry) = (30 + f % 20, 40 + f / 20);
        let n = per.min(left);
        left -= n;
        let lines: Vec<String> = (0..n).map(|i| format!("{},{},{}", i % 4, i % 64, (i / 64) % 64)).collect();
        out.push((format!("{rx}_{ry}_thl.json"), serde_json::json!({ "6": lines }).to_string().into_bytes()));
    }
    assert_eq!(left, 0);
    super::super::highlights_tests::read_of(&out)
}

/// The Tile markers tab of `read` at the desktop size, settled.
fn markers_shown(tag: &str, read: super::super::highlights_tests::Read) -> AppHarness {
    let mut h = harness(tag, vec2(1280.0, 800.0));
    super::super::bank_tests::wait_sync_idle(&mut h);
    super::super::highlights_tests::set_read(&mut h, read);
    h.state_mut().as_mut().unwrap().screen = Screen::Highlights;
    h.run_steps(2);
    let tab = h.get_all_by(|n| n.label().is_some_and(|l| l.starts_with("Tile markers \u{b7} "))).next().unwrap().rect().center();
    click(&h, tab, PointerButton::Primary);
    h.run_steps(3);
    h
}

/// The median times of `n` frames of `a` and of `b`, in ms, their frames taken in turn
/// (a, b, a, b…), so a burst of load from other tests weighs on both alike.
fn median_frames_ms(a: &mut AppHarness, b: &mut AppHarness, n: usize) -> (f64, f64) {
    let frame = |h: &mut AppHarness| {
        let at = std::time::Instant::now();
        h.run_steps(1);
        at.elapsed().as_secs_f64() * 1000.0
    };
    let (mut ta, mut tb): (Vec<f64>, Vec<f64>) = (0..n).map(|_| (frame(a), frame(b))).unzip();
    ta.sort_by(f64::total_cmp);
    tb.sort_by(f64::total_cmp);
    (ta[n / 2], tb[n / 2])
}

/// Marker rows laid out (read out) in the last frame.
fn marker_rows(h: &AppHarness) -> usize {
    h.query_all_by(|n| n.value().is_some_and(|v| v == "Ground" || v.starts_with("Floor "))).count()
}

#[test]
fn five_thousand_markers_within_frame_budget() {
    let read = many_markers(5000, 300);
    let crate::session::HighlightsRead::Read(hl) = &read.0 else { unreachable!() };
    assert_eq!((hl.markers.len(), hl.kept.len()), (5000, 0), "all read, none kept");
    let mut small = markers_shown("perf-hl-small", many_markers(5, 1));
    let mut big = markers_shown("perf-hl-big", read);
    assert!(big.query_by_label_contains("Tile markers \u{b7} 5000").is_some());
    let groupings = app(&big).highlights.places_for_test().groupings();
    // The times are a sanity bound only (a debug build, any machine); what the test holds
    // the screen to are the structural checks below: one grouping, the rows in view.
    let (small_ms, big_ms) = median_frames_ms(&mut small, &mut big, 15);
    let budget = small_ms * HL_FRAME_FACTOR + HL_FRAME_SLACK_MS;
    assert!(big_ms <= budget, "a frame with 5,000 markers took {big_ms:.1} ms; with 5, {small_ms:.1} ms (budget {budget:.1} ms)");
    assert_eq!(app(&big).highlights.places_for_test().groupings(), groupings, "grouped once, not per frame");
    let rows = marker_rows(&big);
    assert!((1..=HL_ROWS_LAID_OUT).contains(&rows), "only the rows in view are laid out: {rows}");
    // Scrolled far down, still only those in view.
    let list = big.query_all_by(|n| n.value().is_some_and(|v| v == "Ground")).next().unwrap().rect().center();
    big.hover_at(list);
    for _ in 0..30 {
        big.event(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: vec2(0.0, -4000.0), phase: egui::TouchPhase::Move, modifiers: Default::default(), source: egui::MouseWheelSource::Unknown });
        big.run_steps(1);
    }
    big.run_steps(3);
    let rows = marker_rows(&big);
    assert!((1..=HL_ROWS_LAID_OUT).contains(&rows), "far down too: {rows}");
    assert!(big.query_all_by(|n| n.label().is_some_and(|l| l.starts_with("Around 1952, "))).next().is_none(), "scrolled past the first places");
}
