//! The app's log file, `log.txt`, beside the drafts folder: on the desktop the only trace
//! of a failure (a draft that could not be written, a job that stopped), since a desktop
//! build has no console; on Android (in `no_backup`, which Clear cache keeps) next to
//! logcat, so a phone away from adb has one too (Settings › Results › "Copy log"). It
//! takes the app's own crates' lines at Info and above, the other crates' (wgpu, egui)
//! at Warn and above only. Like every log line of this app it never holds text the user
//! typed, account ids are cut to their last 4 digits and the user's home folder in it is
//! written "~" (it names them).

use std::io::Write;
use std::path::{Path, PathBuf};

const NAME: &str = "log.txt";
const OLD_NAME: &str = "log.old.txt";
/// The size at which `log.txt` becomes `log.old.txt` (which the next rotation replaces).
const MAX_BYTES: u64 = 1_000_000;

/// Appends lines to `log.txt` in its folder. The file is opened for each line, so the
/// logger holds nothing between lines, and every failure is ignored: logging never takes
/// the app down.
pub(crate) struct FileLog {
    dir: PathBuf,
    max_bytes: u64,
    /// One line at a time, so rotation and append don't interleave across threads.
    write: std::sync::Mutex<()>,
    /// Another logger every record goes to as well (Android: logcat).
    also: Option<Box<dyn log::Log>>,
    /// The user's home folder ([`home_folder`]), written "~" in each line.
    home: Option<String>,
}

impl FileLog {
    fn new(dir: &Path, max_bytes: u64) -> FileLog {
        FileLog { dir: dir.to_path_buf(), max_bytes, write: std::sync::Mutex::new(()), also: None, home: None }
    }

    fn append(&self, line: &str) -> std::io::Result<()> {
        let _one = self.write.lock().unwrap_or_else(|e| e.into_inner());
        let path = self.dir.join(NAME);
        if std::fs::metadata(&path).is_ok_and(|m| m.len() >= self.max_bytes) {
            let old = self.dir.join(OLD_NAME);
            let _ = std::fs::remove_file(&old);
            // A rename that fails (the old log open elsewhere, say) must not stop the log:
            // drop the full file instead, and if even that fails go on appending.
            if std::fs::rename(&path, &old).is_err() {
                let _ = std::fs::remove_file(&path);
            }
        }
        std::fs::create_dir_all(&self.dir)?;
        let mut file = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
        file.write_all(line.as_bytes())
    }
}

/// Is `target` (a log record's, its module path) one of the app's own crates
/// (`bankstander_app`, the library nearly every app line comes from; `bankstander`, the
/// desktop binary; `bankstander_android`; `osrs_*`)?
fn own_crate(target: &str) -> bool {
    let krate = target.split("::").next().unwrap_or(target);
    krate == "bankstander" || krate.starts_with("bankstander_") || krate.starts_with("osrs_")
}

/// Where `needle` is in `hay` from byte `from` on, ASCII case ignored when `fold`.
fn find_at(hay: &str, needle: &str, from: usize, fold: bool) -> Option<usize> {
    if !fold {
        return hay[from..].find(needle).map(|i| from + i);
    }
    let (h, n) = (hay.as_bytes(), needle.as_bytes());
    // A byte match of a whole UTF-8 needle starts and ends on char boundaries.
    (from..=h.len().checked_sub(n.len())?).find(|&i| hay.is_char_boundary(i) && h[i..i + n.len()].eq_ignore_ascii_case(n))
}

/// `text` with each `home` in it (with either slash) written "~": a whole path
/// component on both sides, so `/home/al` leaves `/home/alice` and `C:\Users\Al`
/// leaves `C:\Users\Al Smith` alone. A Windows home (a drive's) is matched whatever
/// the case, as Windows names it.
fn without_home(text: String, home: Option<&str>) -> String {
    let Some(home) = home else { return text };
    let fold = home.as_bytes().get(1) == Some(&b':');
    let starts = |c: Option<char>| c.is_none_or(|c| !(c.is_alphanumeric() || "._-".contains(c)));
    let ends = |c: Option<char>| c.is_none_or(|c| "/\\:\"'),;]".contains(c) || (c.is_whitespace() && c != ' '));
    let mut text = text;
    for home in [home.to_owned(), home.replace('\\', "/")] {
        let mut out = String::with_capacity(text.len());
        let mut copied = 0;
        let mut at = 0;
        while let Some(i) = find_at(&text, &home, at, fold) {
            let end = i + home.len();
            if starts(text[..i].chars().next_back()) && ends(text[end..].chars().next()) {
                out.push_str(&text[copied..i]);
                out.push('~');
                copied = end;
            }
            at = end;
        }
        out.push_str(&text[copied..]);
        text = out;
    }
    text
}

impl log::Log for FileLog {
    fn enabled(&self, m: &log::Metadata) -> bool {
        let least = if own_crate(m.target()) { log::Level::Info } else { log::Level::Warn };
        m.level() <= least
    }

    fn log(&self, record: &log::Record) {
        if let Some(also) = &self.also {
            also.log(record);
        }
        if self.enabled(record.metadata()) {
            // With the offset: the backups' names are UTC.
            let at = chrono::Local::now().format("%Y-%m-%d %H:%M:%S%:z");
            let line = format!("{at} {:<5} {}: {}\n", record.level(), record.target(), record.args());
            // Account ids cut to their last 4 digits, whichever crate wrote the line (a
            // backup folder's path names its account's).
            let _ = self.append(&osrs_sync::log_safe(&without_home(line, self.home.as_deref())));
        }
    }

    fn flush(&self) {
        if let Some(also) = &self.also {
            also.flush();
        }
    }
}

/// The user's home folder on `os`, read with `var`: `%USERPROFILE%` on Windows, `$HOME`
/// elsewhere, without a trailing slash; none on Android (its folders name no user) or
/// when it is a bare root ("/", "C:\\"), which every path starts with.
fn home_folder(os: &str, var: impl Fn(&str) -> Option<std::ffi::OsString>) -> Option<String> {
    let v = match os {
        "android" => return None,
        "windows" => var("USERPROFILE")?,
        _ => var("HOME")?,
    };
    let home = v.to_str()?.trim_end_matches(['/', '\\']);
    (home.len() > 2).then(|| home.to_owned())
}

/// Makes the file in `dir` the logger of this process, at Info; every record goes to
/// `also` too. Another logger already installed is left alone.
pub(crate) fn install(dir: &Path, also: Option<Box<dyn log::Log>>) {
    let home = home_folder(std::env::consts::OS, |k| std::env::var_os(k));
    let file = FileLog { also, home, ..FileLog::new(dir, MAX_BYTES) };
    if log::set_boxed_logger(Box::new(file)).is_ok() {
        log::set_max_level(log::LevelFilter::Info);
    }
}

/// The folder of the log of the app whose cache folder is `cache`: beside the drafts
/// folder, in the app's private storage (desktop: `<data folder>/bankstander/`; Android:
/// `<app data>/no_backup`, which Clear cache keeps).
pub(crate) fn dir_for(cache: &Path) -> PathBuf {
    dir_on(cache, cfg!(target_os = "android"))
}

/// [`dir_for`] for `android` or not.
fn dir_on(cache: &Path, android: bool) -> PathBuf {
    let drafts = crate::drafts::dir_on(cache, android);
    drafts.parent().map_or_else(|| cache.to_path_buf(), Path::to_path_buf)
}

/// The most of each log file [`tail`] reads, from its end: far more than its lines need.
const TAIL_BYTES: u64 = 256 << 10;

/// The last [`TAIL_BYTES`] of `path` (a line cut at the start dropped), or `None` if it
/// can't be read.
fn read_end(path: &Path) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let from = len.saturating_sub(TAIL_BYTES);
    f.seek(SeekFrom::Start(from)).ok()?;
    let mut b = Vec::new();
    f.read_to_end(&mut b).ok()?;
    let text = String::from_utf8_lossy(&b).into_owned();
    Some(match (from > 0, text.find('\n')) {
        (true, Some(i)) => text[i + 1..].to_string(),
        _ => text,
    })
}

/// The log's last `n` lines in `dir`, oldest first (the rotated file's end, then the
/// current one's), each with its line break; `None` when there is no log yet. Only the
/// end of each file is read.
pub(crate) fn tail(dir: &Path, n: usize) -> Option<String> {
    let read = |name| read_end(&dir.join(name));
    let (old, new) = (read(OLD_NAME), read(NAME));
    if old.is_none() && new.is_none() {
        return None;
    }
    let all = old.unwrap_or_default() + &new.unwrap_or_default();
    let lines: Vec<&str> = all.lines().collect();
    Some(lines[lines.len().saturating_sub(n)..].iter().map(|l| format!("{l}\n")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use log::Log;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join("bankstander-log-tests").join(format!("{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    /// The log is kept beside the drafts, in the app's private storage: on Android in
    /// `no_backup` (so Clear cache keeps it), on the desktop in the app's data folder.
    #[test]
    fn the_log_is_kept_beside_the_drafts_not_in_the_cache() {
        assert_eq!(dir_on(Path::new("/data/user/0/app/cache"), true), Path::new("/data/user/0/app/no_backup"));
        assert_eq!(dir_on(Path::new("C:/x/bankstander/cache"), false), Path::new("C:/x/bankstander"));
        assert_eq!(dir_on(Path::new("/tmp/t"), true), Path::new("/tmp/t"));
    }

    fn write(l: &FileLog, level: log::Level, text: &str) {
        write_from(l, "bankstander::t", level, text);
    }

    fn write_from(l: &FileLog, target: &str, level: log::Level, text: &str) {
        l.log(&log::Record::builder().level(level).target(target).args(format_args!("{text}")).build());
    }

    /// The app's own crates log Info and above; the others (wgpu naming the GPU and its
    /// driver at each start, say) only Warn and above, so the app's own lines aren't
    /// buried (ST-7).
    #[test]
    fn other_crates_log_warnings_only() {
        use log::Level::{Info, Warn};
        let dir = scratch("targets");
        let l = FileLog::new(&dir, MAX_BYTES);
        let lines = [
            ("wgpu_hal::vulkan::adapter", Info, "the GPU and its driver"),
            ("egui_wgpu", Info, "cooperative matrix configurations"),
            ("egui_wgpu", Warn, "a warning of another crate"),
            ("osrs_map::store", Info, "a map line"),
            ("osrs_sync::backup", Info, "a sync line"),
            ("bankstander_app::drafts", Info, "draft written"),
            ("bankstander", Info, "a binary line"),
            ("bankstander_android", Info, "an android line"),
            ("bankstanderish", Info, "not the app's"),
        ];
        for (target, level, text) in lines {
            write_from(&l, target, level, text);
        }
        let text = std::fs::read_to_string(dir.join(NAME)).unwrap();
        for kept in ["a warning of another crate", "a map line", "a sync line", "draft written", "a binary line", "an android line"] {
            assert!(text.contains(kept), "{kept:?} kept: {text}");
        }
        for dropped in ["the GPU and its driver", "cooperative matrix", "not the app's"] {
            assert!(!text.contains(dropped), "{dropped:?} dropped: {text}");
        }
    }

    /// The user's home folder (which names them) is never in a line: it is written "~",
    /// with either slash (ST-7).
    #[test]
    fn the_home_folder_is_written_as_a_tilde() {
        let dir = scratch("home");
        let l = FileLog { home: home_folder("windows", |k| (k == "USERPROFILE").then(|| r"C:\Users\Someone".into())), ..FileLog::new(&dir, MAX_BYTES) };
        write_from(&l, "osrs_map::store", log::Level::Warn, r"map: writing C:\Users\Someone\AppData\Local\bankstander\cache\map\x: denied");
        write(&l, log::Level::Warn, "could not read C:/Users/Someone/.runelite/profiles2/a.properties");
        let text = std::fs::read_to_string(dir.join(NAME)).unwrap();
        assert!(!text.contains("Someone"), "{text}");
        assert!(text.contains(r"map: writing ~\AppData\Local\bankstander\cache\map\x: denied"), "{text}");
        assert!(text.contains("could not read ~/.runelite/profiles2/a.properties"), "{text}");
        // A whole folder name only.
        assert_eq!(without_home("/home/al/x and /home/alice/y /home/al".into(), Some("/home/al")), "~/x and /home/alice/y ~");
    }

    /// The home folder is a whole path component on both sides: `C:\Users\Al` leaves
    /// `C:\Users\Al Smith` alone (and a longer path that merely contains it); on Windows
    /// it is matched whatever the case, as Windows names it (ST-7 follow-up).
    #[test]
    fn the_home_folder_is_a_whole_component_and_windows_ignores_case() {
        let al = Some(r"C:\Users\Al");
        assert_eq!(without_home(r"C:\Users\Al Smith\x".into(), al), r"C:\Users\Al Smith\x");
        assert_eq!(without_home(r"read C:\Users\Al\x: denied; C:\Users\Al".into(), al), r"read ~\x: denied; ~");
        assert_eq!(without_home(r"c:\users\al\x and C:/USERS/AL/y".into(), al), r"~\x and ~/y");
        assert_eq!(without_home(r"XC:\Users\Al\x".into(), al), r"XC:\Users\Al\x", "not a component start");
        // Elsewhere case counts: /home/Al is another folder than /home/al.
        assert_eq!(without_home("/home/Al/x".into(), Some("/home/al")), "/home/Al/x");
    }

    /// Account ids are cut to their last 4 digits in every line, whatever crate logs it:
    /// a leftover backup folder's path names its account's folder (ST-7 follow-up).
    #[test]
    fn account_ids_are_cut_in_every_line() {
        let dir = scratch("ids");
        let l = FileLog::new(&dir, MAX_BYTES);
        write_from(&l, "osrs_sync::backup", log::Level::Info, "removed the leftover temporary folder D:/sync/osrs_backups/u0-123456789/.2026-12-30_10-00-00Z.osrs-tmp");
        let text = std::fs::read_to_string(dir.join(NAME)).unwrap();
        assert!(!text.contains("123456789"), "{text}");
        assert!(text.contains("osrs_backups/u0-\u{2026}6789/"), "{text}");
    }

    /// The home folder is %USERPROFILE% on Windows and $HOME elsewhere; none on Android,
    /// whose folders name no user, or when it is a bare root ("/", "C:\\").
    #[test]
    fn home_folder_per_platform() {
        let vars = |k: &str| match k {
            "USERPROFILE" => Some(r"C:\Users\Someone\".into()),
            "HOME" => Some("/home/someone".into()),
            _ => None,
        };
        assert_eq!(home_folder("windows", vars).as_deref(), Some(r"C:\Users\Someone"));
        assert_eq!(home_folder("linux", vars).as_deref(), Some("/home/someone"));
        assert_eq!(home_folder("macos", vars).as_deref(), Some("/home/someone"));
        assert_eq!(home_folder("android", vars), None);
        assert_eq!(home_folder("linux", |_| Some("/".into())), None);
        assert_eq!(home_folder("windows", |_| Some(r"C:\".into())), None);
        assert_eq!(home_folder("linux", |_| None), None);
    }

    #[test]
    fn writes_info_and_above_only() {
        let dir = scratch("levels");
        let l = FileLog::new(&dir, MAX_BYTES);
        write(&l, log::Level::Debug, "quiet");
        write(&l, log::Level::Info, "hello");
        write(&l, log::Level::Error, "broken");
        let text = std::fs::read_to_string(dir.join(NAME)).unwrap();
        assert!(!text.contains("quiet"), "{text}");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2, "{text}");
        assert!(lines[0].ends_with("INFO  bankstander::t: hello"), "{}", lines[0]);
        assert!(lines[1].ends_with("ERROR bankstander::t: broken"), "{}", lines[1]);
    }

    /// Each line starts with its local time and UTC offset, so it lines up with the
    /// backups' UTC names.
    #[test]
    fn log_lines_carry_the_utc_offset() {
        let dir = scratch("offset");
        let l = FileLog::new(&dir, MAX_BYTES);
        write(&l, log::Level::Info, "stamped");
        let text = std::fs::read_to_string(dir.join(NAME)).unwrap();
        let line = text.lines().next().unwrap();
        let b = line.as_bytes();
        let digits = |r: std::ops::Range<usize>| b[r].iter().all(u8::is_ascii_digit);
        // `2026-12-17 09:30:00+01:00 `
        let shape = line.len() > 26
            && digits(0..4)
            && b[4] == b'-'
            && digits(5..7)
            && b[7] == b'-'
            && digits(8..10)
            && b[10] == b' '
            && digits(11..13)
            && b[13] == b':'
            && digits(14..16)
            && b[16] == b':'
            && digits(17..19)
            && matches!(b[19], b'+' | b'-')
            && digits(20..22)
            && b[22] == b':'
            && digits(23..25)
            && b[25] == b' ';
        assert!(shape, "{line}");
    }

    /// The last lines, across a rotation: the old file's end, then the new one.
    #[test]
    fn tail_reads_the_last_lines_across_the_rotation() {
        let dir = scratch("tail");
        assert_eq!(tail(&dir, 3), None, "no log yet");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(OLD_NAME), "a\nb\nc\n").unwrap();
        std::fs::write(dir.join(NAME), "d\ne\n").unwrap();
        assert_eq!(tail(&dir, 3).as_deref(), Some("c\nd\ne\n"));
        assert_eq!(tail(&dir, 10).as_deref(), Some("a\nb\nc\nd\ne\n"));
        assert_eq!(tail(&dir, 1).as_deref(), Some("e\n"));
        // A long log is read from its end only; a line cut there is left out.
        let long: String = (0..40_000).map(|i| format!("line {i:05} of a long log\n")).collect();
        std::fs::write(dir.join(NAME), long).unwrap();
        std::fs::remove_file(dir.join(OLD_NAME)).unwrap();
        let t = tail(&dir, 100_000).unwrap();
        assert!(t.ends_with("line 39999 of a long log\n"));
        assert!(t.starts_with("line ") && (t.len() as u64) <= TAIL_BYTES, "{}", &t[..40]);
    }

    #[test]
    fn rotates_to_the_old_file_past_the_limit() {
        let dir = scratch("rotate");
        let l = FileLog::new(&dir, 100);
        for i in 0..3 {
            write(&l, log::Level::Info, &format!("line number {i} of the test"));
        }
        let old = std::fs::read_to_string(dir.join(OLD_NAME)).expect("rotated");
        let new = std::fs::read_to_string(dir.join(NAME)).unwrap();
        assert!(old.contains("line number 0 ") && old.contains("line number 1 "), "{old}");
        assert_eq!(new.lines().count(), 1, "the new file starts afresh: {new}");
        assert!(new.contains("line number 2 "), "{new}");
    }

    #[test]
    fn a_failed_rotation_keeps_logging() {
        let dir = scratch("rotate-fails");
        let l = FileLog::new(&dir, 40);
        write(&l, log::Level::Info, "first line that fills the file");
        // A folder where the old log goes: nothing can be renamed onto it or removed as a file.
        std::fs::create_dir_all(dir.join(OLD_NAME)).unwrap();
        write(&l, log::Level::Info, "second line after the failed rotation");
        write(&l, log::Level::Info, "third line");
        let text = std::fs::read_to_string(dir.join(NAME)).unwrap();
        // The full file was dropped (no rotation possible), and the newest line is there.
        assert!(text.contains("third line") && !text.contains("first line"), "{text}");
    }

    #[test]
    fn an_unwritable_folder_never_panics() {
        let dir = scratch("unwritable");
        std::fs::create_dir_all(dir.parent().unwrap()).unwrap();
        // A file where the folder should be: neither creating it nor writing in it can work.
        std::fs::write(&dir, b"not a folder").unwrap();
        let l = FileLog::new(&dir, MAX_BYTES);
        write(&l, log::Level::Error, "lost");
        assert!(l.append("x").is_err(), "the failure is reported to the caller, who ignores it");
    }
}
