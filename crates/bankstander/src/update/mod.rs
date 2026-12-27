//! The self-updater: once a day it asks GitHub for the newest release's tag, and an update
//! is installed only on the user's click, only as the release's signed list says (see
//! `docs/plans/2026-12-27-updater.md`). Pure logic here; egui in `ui/`.

use std::path::{Path, PathBuf};

pub(crate) mod check;
pub(crate) mod net;
pub(crate) mod signed;
pub(crate) mod version;

/// The updater's folder (its `state.txt`, and later its downloads), in the app's private
/// storage beside the drafts: on the desktop `%LOCALAPPDATA%\bankstander\update` (or inside
/// any other cache folder), on Android `<app data>/no_backup/update`. Machine state, so
/// never in the sync folder, which PCs may share.
pub(crate) fn dir_for(cache_dir: &Path) -> PathBuf {
    dir_on(cache_dir, cfg!(target_os = "android"))
}

/// [`dir_for`] for `android` or not.
fn dir_on(cache_dir: &Path, android: bool) -> PathBuf {
    let drafts = crate::drafts::dir_on(cache_dir, android);
    drafts.parent().unwrap_or(cache_dir).join("update")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dir_for_is_beside_drafts_and_in_no_backup_on_android() {
        assert_eq!(dir_on(Path::new("/data/user/0/app/cache"), true), Path::new("/data/user/0/app/no_backup/update"));
        assert_eq!(dir_on(Path::new("C:/x/bankstander/cache"), false), Path::new("C:/x/bankstander/update"));
        assert_eq!(dir_on(Path::new("/tmp/t"), false), Path::new("/tmp/t/update"));
        assert_eq!(dir_on(Path::new("/tmp/t"), true), Path::new("/tmp/t/update"));
        for (cache, android) in [("/data/user/0/app/cache", true), ("/home/u/bankstander/cache", false), ("/tmp/t", false)] {
            let drafts = crate::drafts::dir_on(Path::new(cache), android);
            assert_eq!(dir_on(Path::new(cache), android).parent(), drafts.parent(), "{cache}");
        }
    }
}
