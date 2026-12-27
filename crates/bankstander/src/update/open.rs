//! Download: the release page in the system's browser. Always [`RELEASE_PAGE`], never a
//! URL from an answer.

use std::ffi::OsString;
use std::path::PathBuf;

use super::check::RELEASE_PAGE;

/// The program and arguments that open `url` on `os` (std::env::consts::OS).
#[cfg_attr(target_os = "android", allow(dead_code))] // the phone opens it through Java
pub(crate) fn opener(os: &str, system_root: Option<OsString>, url: &str) -> Option<(PathBuf, Vec<OsString>)> {
    let program = match os {
        // Explorer by its full path (not one found on the PATH); its exit code means nothing.
        "windows" => PathBuf::from(system_root.filter(|r| !r.is_empty()).unwrap_or_else(|| r"C:\Windows".into())).join("explorer.exe"),
        "linux" => PathBuf::from("xdg-open"),
        "macos" => PathBuf::from("/usr/bin/open"),
        _ => return None,
    };
    Some((program, vec![OsString::from(url)]))
}

/// [`opener`] for the release page: no URL can be passed in.
#[cfg_attr(target_os = "android", allow(dead_code))]
fn release_opener(os: &str, system_root: Option<OsString>) -> Option<(PathBuf, Vec<OsString>)> {
    opener(os, system_root, RELEASE_PAGE)
}

/// Opens RELEASE_PAGE; Err(why) for a toast.
pub(crate) fn open_release_page() -> Result<(), String> {
    #[cfg(target_os = "android")]
    {
        crate::android::open_url(RELEASE_PAGE)
    }
    #[cfg(not(target_os = "android"))]
    {
        use std::process::{Command, Stdio};
        let (program, args) = release_opener(std::env::consts::OS, std::env::var_os("SystemRoot")).ok_or("this system has no known way to open a browser")?;
        let mut child = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?;
        // Not waited for here; reaped on a thread of its own when it ends.
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    }
}

/// What `App::styled` (every UI test) opens: nothing. Only `App::new` opens the browser.
pub(crate) fn no_browser() -> Result<(), String> {
    Err("no browser in this build".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn opener_per_os() {
        let url = "https://example.com/x";
        let (prog, args) = opener("windows", Some(OsString::from(r"D:\Win")), url).unwrap();
        assert_eq!(prog, Path::new(r"D:\Win").join("explorer.exe"));
        assert_eq!(args, vec![OsString::from(url)]);
        for root in [None, Some(OsString::new())] {
            let (prog, _) = opener("windows", root, url).unwrap();
            assert_eq!(prog, Path::new(r"C:\Windows").join("explorer.exe"), "no SystemRoot");
        }
        assert_eq!(opener("linux", None, url), Some((PathBuf::from("xdg-open"), vec![OsString::from(url)])));
        assert_eq!(opener("macos", None, url), Some((PathBuf::from("/usr/bin/open"), vec![OsString::from(url)])));
        assert_eq!(opener("android", None, url), None);
        assert_eq!(opener("plan9", None, url), None);
    }

    #[test]
    fn the_page_is_fixed() {
        assert_eq!(RELEASE_PAGE, "https://github.com/Extreme-Hunt/bankstander/releases/latest");
        // What open_release_page runs on each desktop: the page is its only argument.
        for os in ["windows", "linux", "macos"] {
            let (_, args) = release_opener(os, Some(OsString::from("R"))).unwrap_or_else(|| panic!("{os}"));
            assert_eq!(args, [OsString::from(RELEASE_PAGE)], "{os}");
        }
        // The phone opens it through Java, not a program.
        assert_eq!(release_opener("android", None), None);
    }
}
