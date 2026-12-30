//! Map data on disk, and the game cache versions it is drawn from.
//!
//! Under `<cache>/map/`: `ref/<cache_id>-<index>.dat`, the reference tables of indexes 2,
//! 5, 8 and 9 as served; `groups/<index>-<group>-<crc:08x>.dat`, groups as served (the
//! definitions' and the regions'), checked against their CRC before they are written and
//! after they are read, so a new game cache fetches only the groups whose CRC changed;
//! `version.txt`, `good <id>` and maybe `previous <id>`; `whole.txt`, the last whole-map
//! download (see [`Store::drop_old`]). A file is written only once it decodes; a cached
//! file that doesn't (its CRC, its container, its shape) is deleted and fetched once
//! again. A file is fetched by one caller at a time (a second waits, then reads it). Every
//! write is atomic ([`osrs_sync::write_atomic`]); a file read is dated afresh
//! once a day old, and [`Store::prune`] deletes the files no version in use needs, then
//! the oldest of those the versions drawn from don't need past [`CACHE_CAP`] bytes.
//!
//! A newer game cache is adopted once its reference tables and shared definitions
//! decode and no region on disk that is drawn now (with none, region 50_50, as a probe)
//! would stop being drawn: each decodes in it, or in the good version, which becomes the
//! previous one. Until then the last good version is drawn. A region refused in the good
//! version is drawn from the previous one, if it decodes there.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, SystemTime};

use osrs_js5::{check_crc, decode_container, djb2, GroupInfo, Js5Error, OpenRs2, RefTable};

use crate::{decode_defs, decode_region, refused, region_id, DefGroups, Defs, MapError, Region};

/// The map's files on disk are pruned to this many bytes, newest kept, but never a file
/// the versions drawn from need: a whole map is about 12 MB, and a game update adds the
/// regions it changed (all of them at most, about 12 MB more).
pub const CACHE_CAP: u64 = 40 << 20;
/// A file read again is dated afresh (for the prune) once it is this old; a half-written
/// file this old is left over and pruned.
const TOUCH_AFTER: Duration = Duration::from_secs(24 * 60 * 60);
/// The region asked for to prove a new version when none is on disk.
const PROBE: (u8, u8) = (50, 50);
/// The indexes a version needs the reference tables of.
const CONFIG: u32 = 2;
const MAPS: u32 = 5;
const SPRITES: u32 = 8;
const TEXTURES: u32 = 9;
/// Config groups (index 2).
const UNDERLAYS: u32 = 1;
const OVERLAYS: u32 = 4;
const LOCS: u32 = 6;

/// Where map data comes from: OpenRS2 ([`OpenRs2Fetch`]), or a test's fake.
pub trait Fetch: Send + Sync {
    /// Index `index`'s reference table of cache `cache`: its container, as served.
    fn reference_table(&self, cache: u32, index: u32) -> Result<Vec<u8>, Js5Error>;
    /// Group `g` of index `index` (of cache `cache`): its container, as served, matching
    /// `g`'s CRC.
    fn group(&self, cache: u32, index: u32, g: &GroupInfo) -> Result<Vec<u8>, Js5Error>;
}

/// [`Fetch`] from archive.openrs2.org. Region groups (index 5) are asked for by their
/// version and CRC, as OpenRS2 asks of a client fetching many groups.
#[derive(Default)]
pub struct OpenRs2Fetch(OpenRs2);

impl OpenRs2Fetch {
    pub fn new() -> OpenRs2Fetch {
        OpenRs2Fetch(OpenRs2::new())
    }
}

impl Fetch for OpenRs2Fetch {
    fn reference_table(&self, cache: u32, index: u32) -> Result<Vec<u8>, Js5Error> {
        self.0.raw_reference_table(cache, index)
    }

    fn group(&self, cache: u32, index: u32, g: &GroupInfo) -> Result<Vec<u8>, Js5Error> {
        match index {
            MAPS => self.0.raw_group_by_checksum(index, g),
            _ => self.0.raw_group(cache, index, g),
        }
    }
}

/// One game cache's map: its definitions and its index 5 table (the regions there).
#[derive(Debug)]
pub struct Version {
    pub cache_id: u32,
    pub defs: Arc<Defs>,
    regions: RefTable,
    /// The definition groups it was built from: (index, group, CRC).
    def_groups: Vec<(u32, u32, u32)>,
}

impl Version {
    /// The regions in this version's index 5, in id order.
    pub fn regions(&self) -> Vec<(u8, u8)> {
        self.regions.groups.iter().filter_map(|g| u16::try_from(g.id).ok()).map(|id| ((id >> 8) as u8, id as u8)).collect()
    }

    /// The names of the files under `ref/` and `groups/` this version reads (as
    /// `ref/<name>` and `groups/<name>`), of its regions those `region` keeps, put in
    /// `into`.
    fn files(&self, region: impl Fn(u8, u8) -> bool, into: &mut HashSet<String>) {
        for index in [CONFIG, MAPS, SPRITES, TEXTURES] {
            into.insert(format!("ref/{}", ref_name(self.cache_id, index)));
        }
        for &(index, group, crc) in &self.def_groups {
            into.insert(format!("groups/{}", group_name(index, group, crc)));
        }
        for g in &self.regions.groups {
            let Ok(id) = u16::try_from(g.id) else { continue };
            if region((id >> 8) as u8, id as u8) {
                into.insert(format!("groups/{}", group_name(MAPS, g.id, g.crc)));
            }
        }
    }

    /// Whether region (`rx`, `ry`) is in this version's index 5.
    pub fn has_region(&self, rx: u8, ry: u8) -> bool {
        self.regions.group(region_id(rx, ry)).is_some()
    }
}

/// The versions the map is drawn from.
#[derive(Debug, Clone, Default)]
pub struct Versions {
    /// The version drawn.
    pub good: Option<Arc<Version>>,
    /// The good version before it: regions the good one refuses are drawn from it.
    pub previous: Option<Arc<Version>>,
    /// The previous version's cache id: when it could not be loaded (offline),
    /// [`Store::find_region`] tries it again.
    pub previous_id: Option<u32>,
    /// The newest cache is refused (its definitions, or a region on disk, don't decode):
    /// the map is from an older game version. Tried again next run.
    pub newest_refused: bool,
}

/// The last whole-map download (`whole.txt`): its game version, and the regions that
/// version refused.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Whole {
    pub cache_id: u32,
    pub refused: BTreeSet<(u8, u8)>,
}

/// Why [`Store::drop_old`] couldn't finish: the previous version's tables can't be
/// fetched, or the disk refused a write or a deletion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DropError {
    Offline(String),
    Disk(String),
}

impl std::fmt::Display for DropError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DropError::Offline(e) | DropError::Disk(e) => f.write_str(e),
        }
    }
}

/// A region looked for.
#[derive(Debug)]
pub enum Found {
    /// From `version`; `older` when the good version refuses it and it comes from the
    /// previous one.
    Here { version: Arc<Version>, region: Region, older: bool },
    /// Not in the good version's index 5 (open sea): nothing to draw.
    Absent,
}

/// How long a caller of [`Store`] waits for another caller's fetch of the same region
/// group (index 5; tables and definitions, up to MBs, are waited for whole): a region's
/// fetch takes well under a second, so a longer one hangs (a network just left) and the
/// caller rather says it is offline, freeing its worker, than waits as long as the
/// request's own timeouts (MP-1, round 5).
pub const FETCH_PATIENCE: Duration = Duration::from_secs(4);

/// What whole-map downloads read of the good version, in the map folder (see
/// [`Store::read_so_far`]).
const READ_TXT: &str = "read.txt";

/// The map's data on disk, fetched with a [`Fetch`] when missing.
pub struct Store {
    /// `<cache>/map`.
    dir: PathBuf,
    fetch: Arc<dyn Fetch>,
    /// Versions built this run, by cache id (the good and previous ones).
    built: Mutex<HashMap<u32, Arc<Version>>>,
    /// Cache ids refused this run: not built again until the next.
    refused: Mutex<HashSet<u32>>,
    /// Held while `version.txt` may change ([`Store::versions`]) and while files are
    /// deleted ([`Store::drop_old`], [`Store::prune`]), so a deletion never goes by a
    /// version.txt that is being replaced, nor deletes what a version being adopted fetched.
    files: Mutex<()>,
    /// The files being fetched: a second caller wanting one (the whole-map download and the
    /// map view on one region, say) waits for the first, then reads it from disk; two
    /// writes of one file would collide on its temporary name. A region group is waited
    /// for `patience` at most, then the caller is offline without touching the file.
    fetching: Mutex<HashSet<PathBuf>>,
    /// Signalled as each fetch in `fetching` ends.
    fetched: Condvar,
    /// How long a caller waits for another's fetch of a region group it wants
    /// ([`FETCH_PATIENCE`]); other files are waited for as long as they take.
    patience: Duration,
    /// The version `read.txt` was last written for by this store (appended to then), and
    /// whether a failed write was logged.
    read_txt: Mutex<(Option<u32>, bool)>,
    /// Tests: callers waiting for another's fetch.
    #[cfg(test)]
    waiting: std::sync::atomic::AtomicUsize,
    /// Tests: called when a cached file read doesn't open, before anything is done about it.
    #[cfg(test)]
    bad_read: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

impl Store {
    pub fn new(cache_dir: &Path, fetch: Arc<dyn Fetch>) -> Store {
        Store {
            dir: cache_dir.join("map"),
            fetch,
            built: Mutex::default(),
            refused: Mutex::default(),
            files: Mutex::default(),
            fetching: Mutex::default(),
            fetched: Condvar::new(),
            patience: FETCH_PATIENCE,
            read_txt: Mutex::default(),
            #[cfg(test)]
            waiting: Default::default(),
            #[cfg(test)]
            bad_read: Mutex::default(),
        }
    }

    /// This store with callers waiting `patience` for another's fetch ([`FETCH_PATIENCE`]
    /// otherwise).
    pub fn with_patience(self, patience: Duration) -> Store {
        Store { patience, ..self }
    }

    /// The versions to draw from: the good and previous ones of `version.txt`, and
    /// `newest` (the newest cache id known) built and adopted if it is newer than the good
    /// one and all it needs decodes (see [`Store::adopt`]). A refused newest keeps the old
    /// ones, with `newest_refused`; a newest that can't be fetched keeps them without.
    /// With no good version left, the error why. Adopting may fetch every region on disk
    /// whose CRC changed: call it off the UI thread, under the fetch backoff.
    pub fn versions(&self, newest: Option<u32>) -> Result<Versions, MapError> {
        let _files = lock(&self.files);
        let (good_id, previous_id) = self.read_version_file();
        let previous_id = previous_id.filter(|&p| Some(p) != good_id);
        let good = good_id.map(|id| self.version(id));
        // A refused previous version is none; one that can't be fetched is an error for
        // whoever needs it.
        let previous = match previous_id.map(|id| self.version(id)) {
            None | Some(Err(MapError::Refused(_))) => Ok(None),
            Some(Ok(v)) => Ok(Some(v)),
            Some(Err(e)) => Err(e),
        };
        let mut vs = Versions { good: good.clone().and_then(Result::ok), previous: previous.clone().ok().flatten(), previous_id, newest_refused: false };
        let Some(n) = newest.filter(|&n| good_id.is_none_or(|g| n > g)) else {
            self.keep(&vs);
            return match (vs.good.is_some(), good) {
                (true, _) => Ok(vs),
                (false, Some(Err(e))) => Err(e),
                (false, _) => Err(MapError::Offline("no map version yet: the newest game cache is not known".into())),
            };
        };
        let outcome = if lock(&self.refused).contains(&n) {
            Err(refused(format!("game cache {n} was refused this run")))
        } else {
            self.adopt(n, vs.good.as_deref(), previous)
        };
        match outcome {
            Ok(new) => {
                let mut text = format!("good {n}\n");
                if let Some(g) = good_id {
                    text += &format!("previous {g}\n");
                }
                if let Err(e) = osrs_sync::write_atomic(&self.dir.join("version.txt"), text.as_bytes()) {
                    log::warn!("map: writing version.txt: {e}");
                }
                vs = Versions { previous: vs.good.take(), previous_id: good_id, good: Some(new), newest_refused: false };
                self.keep(&vs);
                Ok(vs)
            }
            Err(e) => {
                if matches!(e, MapError::Refused(_)) {
                    log::warn!("map: game cache {n} refused: {e}");
                    lock(&self.refused).insert(n);
                    vs.newest_refused = true;
                }
                self.keep(&vs);
                if vs.good.is_some() {
                    Ok(vs)
                } else {
                    Err(e)
                }
            }
        }
    }

    /// Region (`rx`, `ry`) from the good version, or, refused there, from the previous one
    /// (`older`). A refused region is not kept on disk: asked again, it is fetched again,
    /// so the caller remembers refusals for the run. Offline, a region the last whole-map
    /// download of the good version found refused (`whole.txt`) is taken as refused, so
    /// it is drawn from the previous version's kept file, as online.
    pub fn find_region(&self, vs: &Versions, rx: u8, ry: u8) -> Result<Found, MapError> {
        let good = vs.good.as_ref().ok_or_else(|| MapError::Offline("no map version yet".into()))?;
        let refusal = match self.region_in(good, rx, ry) {
            Ok(Some(region)) => return Ok(Found::Here { version: good.clone(), region, older: false }),
            Ok(None) => return Ok(Found::Absent),
            Err(e @ MapError::Offline(_)) => {
                if !self.whole().is_some_and(|w| w.cache_id == good.cache_id && w.refused.contains(&(rx, ry))) {
                    return Err(e);
                }
                refused(format!("region {rx}_{ry}: refused by game cache {} in the whole-map download", good.cache_id))
            }
            Err(e) => e,
        };
        // The previous version, loaded again if it could not be before.
        let previous = match (&vs.previous, vs.previous_id) {
            (Some(p), _) => Some(p.clone()),
            (None, Some(id)) => match self.version(id) {
                Ok(p) => Some(p),
                Err(e @ MapError::Offline(_)) => return Err(e),
                Err(MapError::Refused(_)) => None,
            },
            (None, None) => None,
        };
        if let Some(previous) = previous {
            match self.region_in(&previous, rx, ry) {
                Ok(Some(region)) => return Ok(Found::Here { version: previous, region, older: true }),
                Err(e @ MapError::Offline(_)) => return Err(e),
                Ok(None) | Err(MapError::Refused(_)) => {}
            }
        }
        Err(refusal)
    }

    /// Region (`rx`, `ry`) of version `v` alone, checked against its definitions; `None`
    /// when it is not in `v`'s index 5.
    pub fn region_in(&self, v: &Version, rx: u8, ry: u8) -> Result<Option<Region>, MapError> {
        let Some(info) = v.regions.group(region_id(rx, ry)) else { return Ok(None) };
        let region = self.group(v.cache_id, MAPS, info, |data| decode_region(rx, ry, info, data))?;
        v.defs.check(&region)?;
        Ok(Some(region))
    }

    /// Whether region (`rx`, `ry`) of `v` is on disk under the CRC `v` lists for it (a
    /// file is written only once it decodes). Not read: one stat.
    pub fn on_disk(&self, v: &Version, rx: u8, ry: u8) -> bool {
        v.regions.group(region_id(rx, ry)).is_some_and(|g| self.dir.join("groups").join(group_name(MAPS, g.id, g.crc)).is_file())
    }

    /// The last whole-map download, from `whole.txt`; none when there was none (or the
    /// file can't be read).
    pub fn whole(&self) -> Option<Whole> {
        let text = std::fs::read_to_string(self.dir.join("whole.txt")).ok()?;
        let mut lines = text.lines();
        let cache_id = lines.next()?.strip_prefix("whole ")?.trim().parse().ok()?;
        let refused = lines
            .filter_map(|l| {
                let mut xy = l.strip_prefix("refused ")?.split(' ');
                Some((xy.next()?.parse().ok()?, xy.next()?.parse().ok()?))
            })
            .collect();
        Some(Whole { cache_id, refused })
    }

    /// The regions a whole-map download of version `cache_id` has read, each with whether
    /// that version refuses it, from `read.txt` (none when it is another version's, or not
    /// there): a later download needn't read them again, also after a restart. A line
    /// that isn't whole is skipped.
    pub fn read_so_far(&self, cache_id: u32) -> HashMap<(u8, u8), bool> {
        let text = std::fs::read_to_string(self.dir.join(READ_TXT)).unwrap_or_default();
        let mut lines = text.split_terminator('\n');
        if lines.next().and_then(|l| l.strip_prefix("read ")).and_then(|id| id.parse::<u32>().ok()) != Some(cache_id) {
            return HashMap::new();
        }
        lines
            .filter_map(|l| {
                let mut parts = l.split(' ');
                let (rx, ry, what) = (parts.next()?.parse().ok()?, parts.next()?.parse().ok()?, parts.next()?);
                let refused = match what {
                    "ok" => false,
                    "refused" => true,
                    _ => return None,
                };
                parts.next().is_none().then_some(((rx, ry), refused))
            })
            .collect()
    }

    /// Region `r` read by a whole-map download of version `cache_id`, which refuses it or
    /// not: a line appended to `read.txt` (started afresh when it is another version's).
    /// A failed write only means reading the region again later: logged once.
    pub fn note_read(&self, cache_id: u32, r: (u8, u8), refused: bool) {
        let path = self.dir.join(READ_TXT);
        let line = format!("{} {} {}\n", r.0, r.1, if refused { "refused" } else { "ok" });
        let mut known = lock(&self.read_txt);
        let header = || -> Option<u32> {
            let mut first = String::new();
            std::io::BufRead::read_line(&mut std::io::BufReader::new(std::fs::File::open(&path).ok()?), &mut first).ok()?;
            first.trim_end().strip_prefix("read ")?.parse().ok()
        };
        // A file this store didn't write last may end in a line cut short (the app closed
        // mid-write): the first line appended goes on a line of its own.
        let torn = || std::fs::read(&path).is_ok_and(|b| b.last().is_some_and(|&c| c != b'\n'));
        let written = if known.0 == Some(cache_id) || header() == Some(cache_id) {
            let line = if known.0 != Some(cache_id) && torn() { format!("\n{line}") } else { line };
            std::fs::OpenOptions::new().append(true).open(&path).and_then(|mut f| std::io::Write::write_all(&mut f, line.as_bytes()))
        } else {
            osrs_sync::write_atomic(&path, format!("read {cache_id}\n{line}").as_bytes())
        };
        match written {
            Ok(()) => known.0 = Some(cache_id),
            Err(e) => {
                known.0 = None;
                if !known.1 {
                    known.1 = true;
                    log::warn!("map: writing {READ_TXT}: {e}");
                }
            }
        }
    }

    /// After a whole-map download of `vs`'s good version, in which it refused the regions
    /// `refused` (each drawn from the previous version if it reads there): records it in
    /// `whole.txt`, then deletes what the good version doesn't use (see
    /// [`Store::clean_up`]). The previous version is kept only for the refused regions
    /// (its tables, its definitions and those regions' files); with none, it goes whole,
    /// its line in `version.txt` first. A file both versions use is one file, and kept.
    ///
    /// Safe to cut short: `version.txt` is written before anything is deleted, only files
    /// no version it names needs are deleted, and the next [`Store::prune`] finishes a
    /// clean-up recorded in `whole.txt`. False, with nothing written or deleted, when a
    /// region of the good version is neither on disk nor in `refused` (the download isn't
    /// whole), or `version.txt` no longer names that good version (a newer one was adopted
    /// meanwhile). With the newest version refused this run, only recorded: nothing is
    /// deleted until a prune with it no longer refused.
    pub fn drop_old(&self, vs: &Versions, refused: &BTreeSet<(u8, u8)>) -> Result<bool, DropError> {
        let _files = lock(&self.files);
        let Some(good) = vs.good.as_ref() else { return Ok(false) };
        let (good_id, previous_id) = self.read_version_file();
        if good_id != Some(good.cache_id) {
            return Ok(false);
        }
        if !good.regions().into_iter().all(|(rx, ry)| refused.contains(&(rx, ry)) || self.on_disk(good, rx, ry)) {
            return Ok(false);
        }
        let mut text = format!("whole {}\n", good.cache_id);
        for (rx, ry) in refused {
            text += &format!("refused {rx} {ry}\n");
        }
        osrs_sync::write_atomic(&self.dir.join("whole.txt"), text.as_bytes()).map_err(|e| DropError::Disk(format!("writing whole.txt: {e}")))?;
        // A newest version refused this run keeps its files for the next try: the prune
        // cleans up once it is no longer refused. The store's own refusals count too, as
        // `vs` may have been taken before a newer version was tried.
        if !vs.newest_refused && !self.newer_refused(good.cache_id) {
            self.clean_up(good, previous_id, refused)?;
        }
        Ok(true)
    }

    /// Deletes what version `good` doesn't use after its whole map is in, those regions
    /// `refused` by it drawn from the previous version `previous_id` (if any), whose tables
    /// are read (fetched if missing) when there are any. With none refused (or the previous
    /// version refused) its line in `version.txt` goes first. `files` held.
    fn clean_up(&self, good: &Version, previous_id: Option<u32>, refused: &BTreeSet<(u8, u8)>) -> Result<(), DropError> {
        let mut keep = HashSet::new();
        good.files(|_, _| true, &mut keep);
        let previous_id = previous_id.filter(|&p| p != good.cache_id);
        let previous = match (refused.is_empty(), previous_id) {
            (false, Some(id)) => match self.version(id) {
                Ok(p) => Some(p),
                Err(MapError::Refused(_)) => None,
                Err(e) => return Err(DropError::Offline(e.to_string())),
            },
            _ => None,
        };
        match &previous {
            Some(p) => p.files(|rx, ry| refused.contains(&(rx, ry)), &mut keep),
            None if previous_id.is_some() => {
                let text = format!("good {}\n", good.cache_id);
                osrs_sync::write_atomic(&self.dir.join("version.txt"), text.as_bytes()).map_err(|e| DropError::Disk(format!("writing version.txt: {e}")))?;
            }
            None => {}
        }
        delete_unneeded(&self.dir, &keep).map_err(|e| DropError::Disk(format!("deleting old map files: {e}")))
    }

    /// Deletes the map's files no version in use needs, then the oldest of the rest past
    /// `cap` bytes, never one the good or the previous version of `vs` needs (the previous
    /// one's as its tables on disk list them when it couldn't be built), nor one of a newer
    /// version refused this run (logged when those alone pass it), and half-written files
    /// older than a day (see [`prune_files`]).
    ///
    /// What is needed: with the good version's whole map recorded (`whole.txt`), what
    /// [`Store::drop_old`] keeps, so a clean-up cut short is finished; else all the good
    /// and the previous version use (a previous version refused is dropped from
    /// `version.txt` first, then needs nothing).
    /// Only by date when that isn't known: `vs` no longer the versions of `version.txt`,
    /// the previous version not loaded (offline), or the newest version refused this run
    /// (its files are kept for the next run's try).
    pub fn prune(&self, vs: &Versions, cap: u64) -> std::io::Result<()> {
        let _files = lock(&self.files);
        let (good_id, previous_id) = self.read_version_file();
        let previous_id = previous_id.filter(|&p| Some(p) != good_id);
        let current = good_id == vs.good.as_ref().map(|g| g.cache_id)
            && previous_id == vs.previous_id
            && !vs.newest_refused
            && !vs.good.as_ref().is_some_and(|g| self.newer_refused(g.cache_id));
        if let (Some(good), true) = (&vs.good, current) {
            match self.whole().filter(|w| w.cache_id == good.cache_id) {
                Some(w) => {
                    if let Err(e) = self.clean_up(good, previous_id, &w.refused) {
                        log::warn!("map: finishing the clean-up after the whole-map download: {e}");
                    }
                }
                None => {
                    let mut keep = HashSet::new();
                    good.files(|_, _| true, &mut keep);
                    let known = match (&vs.previous, previous_id) {
                        (Some(p), _) => {
                            p.files(|_, _| true, &mut keep);
                            true
                        }
                        (None, None) => true,
                        // Refused, it can draw nothing: out of version.txt first, so it
                        // isn't built (fetched) and refused again every run.
                        (None, Some(id)) if lock(&self.refused).contains(&id) => {
                            let text = format!("good {}\n", good.cache_id);
                            osrs_sync::write_atomic(&self.dir.join("version.txt"), text.as_bytes())?;
                            true
                        }
                        (None, Some(_)) => false,
                    };
                    if known {
                        delete_unneeded(&self.dir, &keep)?;
                    }
                }
            }
        }
        // The cap never deletes what the versions drawn from need, nor the files of the
        // versions kept that weren't built: the previous one when it couldn't be (offline;
        // tried again later), and a newer one refused (tried again next run).
        let mut needed = HashSet::new();
        for v in vs.good.iter().chain(&vs.previous) {
            v.files(|_, _| true, &mut needed);
        }
        let refused = lock(&self.refused).clone();
        let unbuilt_previous = vs.previous_id.filter(|id| vs.previous.is_none() && !refused.contains(id));
        let newer_refused = refused.iter().copied().filter(|&id| vs.good.as_ref().is_none_or(|g| id > g.cache_id));
        for id in unbuilt_previous.into_iter().chain(newer_refused) {
            self.files_on_disk(id, &mut needed);
        }
        prune_files(&self.dir, &needed, cap)
    }

    /// Version `id`'s files, as its reference tables on disk list them (`ref/<name>`,
    /// `groups/<name>`, as [`Version::files`]), with nothing fetched or built: its tables,
    /// and the groups each lists (the map keeps a few of them only). A table missing or
    /// unreadable lists nothing.
    fn files_on_disk(&self, id: u32, into: &mut HashSet<String>) {
        for index in [CONFIG, MAPS, SPRITES, TEXTURES] {
            let name = ref_name(id, index);
            let table = std::fs::read(self.dir.join("ref").join(&name)).ok().and_then(|raw| RefTable::parse(&decode_container(&raw).ok()?).ok());
            into.insert(format!("ref/{name}"));
            for g in table.iter().flat_map(|t| &t.groups) {
                into.insert(format!("groups/{}", group_name(index, g.id, g.crc)));
            }
        }
    }

    /// Whether a version newer than `good` was refused this run (its files wait for the
    /// next run's try).
    fn newer_refused(&self, good: u32) -> bool {
        lock(&self.refused).iter().any(|&id| id > good)
    }

    /// Keeps the versions `vs` holds built; lets others go.
    fn keep(&self, vs: &Versions) {
        let ids: Vec<u32> = vs.good.iter().chain(&vs.previous).map(|v| v.cache_id).collect();
        lock(&self.built).retain(|id, _| ids.contains(id));
    }

    /// `version.txt`'s good and previous cache ids; none when it is missing or unreadable.
    fn read_version_file(&self) -> (Option<u32>, Option<u32>) {
        let text = std::fs::read_to_string(self.dir.join("version.txt")).unwrap_or_default();
        let field = |key: &str| {
            text.lines().find_map(|l| l.strip_prefix(key).and_then(|rest| rest.strip_prefix(' ')).and_then(|id| id.trim().parse().ok()))
        };
        (field("good"), field("previous"))
    }

    /// Version `id`, built this run or now; one refused this run is not built again.
    fn version(&self, id: u32) -> Result<Arc<Version>, MapError> {
        if let Some(v) = lock(&self.built).get(&id) {
            return Ok(v.clone());
        }
        if lock(&self.refused).contains(&id) {
            return Err(refused(format!("game cache {id} was refused this run")));
        }
        let v = match self.build(id) {
            Ok(v) => Arc::new(v),
            Err(e) => {
                if matches!(e, MapError::Refused(_)) {
                    lock(&self.refused).insert(id);
                }
                return Err(e);
            }
        };
        lock(&self.built).insert(id, v.clone());
        Ok(v)
    }

    /// Version `id` from its reference tables and definitions.
    fn build(&self, id: u32) -> Result<Version, MapError> {
        let table = |index| self.reference_table(id, index);
        let (config, regions, sprites, textures) = (table(CONFIG)?, table(MAPS)?, table(SPRITES)?, table(TEXTURES)?);
        let def_groups = Mutex::new(Vec::new());
        let group = |index, t: &RefTable, group| -> Result<(GroupInfo, Vec<u8>), MapError> {
            let info = t.group(group).ok_or_else(|| refused(format!("cache {id} index {index} has no group {group}")))?;
            lock(&def_groups).push((index, info.id, info.crc));
            Ok((info.clone(), self.group(id, index, info, |data| Ok(data.to_vec()))?))
        };
        let (_, underlays) = group(CONFIG, &config, UNDERLAYS)?;
        let (_, overlays) = group(CONFIG, &config, OVERLAYS)?;
        let (_, locs) = group(CONFIG, &config, LOCS)?;
        let (texture_info, texture_bytes) = group(TEXTURES, &textures, 0)?;
        let scene_group = sprites.find(djb2("mapscene")).ok_or_else(|| refused(format!("cache {id} has no \"mapscene\" sprites")))?;
        let (_, scenes) = group(SPRITES, &sprites, scene_group)?;
        let g = DefGroups { config: &config, underlays: &underlays, overlays: &overlays, locs: &locs, textures: (&texture_info, &texture_bytes), scenes: &scenes };
        let defs = Arc::new(decode_defs(&g)?);
        Ok(Version { cache_id: id, defs, regions, def_groups: def_groups.into_inner().unwrap_or_else(|e| e.into_inner()) })
    }

    /// Version `n` if it is fit to replace `good` (which becomes the previous version):
    /// built, and no region on disk drawn now (from `good` or `previous`) stops being
    /// drawn, so each decodes in `n` or in `good`. With no good version, every region on
    /// disk (with none, the probe) must decode in `n` itself.
    fn adopt(&self, n: u32, good: Option<&Version>, previous: Result<Option<Arc<Version>>, MapError>) -> Result<Arc<Version>, MapError> {
        let v = self.version(n)?;
        let mut regions = self.regions_on_disk();
        if regions.is_empty() {
            regions.insert(PROBE);
        }
        let drawable = |v: &Version, rx, ry| match self.region_in(v, rx, ry) {
            Ok(r) => Ok(r.is_some()),
            Err(MapError::Refused(_)) => Ok(false),
            Err(e) => Err(e),
        };
        for (rx, ry) in regions {
            let why = match self.region_in(&v, rx, ry) {
                Ok(_) => continue,
                Err(MapError::Refused(why)) => why,
                Err(e) => return Err(e),
            };
            let lost = match good {
                None => true,
                // Still drawn after, from the old good version as the previous one.
                Some(g) if drawable(g, rx, ry)? => false,
                // Drawn now only if from the previous version, which adopting lets go.
                Some(_) => match previous.clone()? {
                    Some(p) => drawable(&p, rx, ry)?,
                    None => false,
                },
            };
            if lost {
                return Err(refused(format!("game cache {n}: {why}")));
            }
        }
        Ok(v)
    }

    /// The regions with a group on disk.
    fn regions_on_disk(&self) -> BTreeSet<(u8, u8)> {
        let Ok(entries) = std::fs::read_dir(self.dir.join("groups")) else { return BTreeSet::new() };
        entries
            .filter_map(|e| {
                let name = e.ok()?.file_name().into_string().ok()?;
                let mut parts = name.strip_suffix(".dat")?.split('-');
                let (index, group, crc) = (parts.next()?, parts.next()?, parts.next()?);
                if index != "5" || crc.len() != 8 || u32::from_str_radix(crc, 16).is_err() || parts.next().is_some() {
                    return None;
                }
                let group: u16 = group.parse().ok()?;
                Some(((group >> 8) as u8, group as u8))
            })
            .collect()
    }

    /// Tests: callers waiting for another's fetch of the same file.
    #[cfg(test)]
    fn waiting_for_test(&self) -> usize {
        self.waiting.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Index `index`'s reference table of cache `id`.
    fn reference_table(&self, id: u32, index: u32) -> Result<RefTable, MapError> {
        let path = self.dir.join("ref").join(ref_name(id, index));
        self.cached(&path, None, None, || self.fetch.reference_table(id, index), |b| Ok(RefTable::parse(b)?))
    }

    /// Group `info` of index `index` (of cache `id`), decompressed and read with `decode`.
    fn group<T>(&self, id: u32, index: u32, info: &GroupInfo, decode: impl Fn(&[u8]) -> Result<T, MapError>) -> Result<T, MapError> {
        let path = self.dir.join("groups").join(group_name(index, info.id, info.crc));
        // Only a region (a few KB) is waited for so long: tables and definitions can be MBs.
        let patience = (index == MAPS).then_some(self.patience);
        self.cached(&path, Some(info), patience, || self.fetch.group(id, index, info), decode)
    }

    /// The container at `path` (checked against `info`'s CRC, when it has one),
    /// decompressed and read with `decode`; a cached one that fails is deleted and
    /// fetched once again. A fetched one is written once it decodes. One fetch of a file at
    /// a time: a caller finding it being fetched waits, then reads it (or, that fetch
    /// failed, fetches it itself).
    fn cached<T>(
        &self,
        path: &Path,
        info: Option<&GroupInfo>,
        patience: Option<Duration>,
        fetch: impl FnOnce() -> Result<Vec<u8>, Js5Error>,
        decode: impl Fn(&[u8]) -> Result<T, MapError>,
    ) -> Result<T, MapError> {
        let open = |raw: &[u8]| -> Result<T, MapError> {
            if let Some(g) = info {
                check_crc(raw, g.crc, g.id)?;
            }
            decode(&decode_container(raw)?)
        };
        // The file read and opened; `Err` with why it doesn't open (or `None`: not there).
        let read = || -> Result<T, Option<MapError>> {
            let raw = std::fs::read(path).map_err(|_| None)?;
            match open(&raw) {
                Ok(t) => {
                    touch(path, SystemTime::now());
                    Ok(t)
                }
                Err(e) => {
                    #[cfg(test)]
                    {
                        let hook = lock(&self.bad_read).clone();
                        if let Some(hook) = hook {
                            hook();
                        }
                    }
                    Err(Some(e))
                }
            }
        };
        // Another caller's fetch is waited for until then, at most (`patience`; none: as
        // long as it takes): past it, offline.
        let deadline = patience.map(|p| std::time::Instant::now() + p);
        loop {
            if let Ok(t) = read() {
                return Ok(t);
            }
            let mut fetching = lock(&self.fetching);
            if !fetching.contains(path) {
                fetching.insert(path.to_path_buf());
                break;
            }
            #[cfg(test)]
            self.waiting.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let (fetching, timed_out) = match deadline {
                Some(d) => {
                    let left = d.saturating_duration_since(std::time::Instant::now());
                    let (f, waited) = self.fetched.wait_timeout_while(fetching, left, |f| f.contains(path)).unwrap_or_else(|e| e.into_inner());
                    (f, waited.timed_out())
                }
                None => (self.fetched.wait_while(fetching, |f| f.contains(path)).unwrap_or_else(|e| e.into_inner()), false),
            };
            #[cfg(test)]
            self.waiting.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            drop(fetching);
            if timed_out {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                return Err(MapError::Offline(format!("map file {name}: another fetch of it is taking long")));
            }
        }
        /// Takes `path` out of the files being fetched however the fetch ends.
        struct Fetching<'a>(&'a Store, &'a Path);
        impl Drop for Fetching<'_> {
            fn drop(&mut self) {
                lock(&self.0.fetching).remove(self.1);
                self.0.fetched.notify_all();
            }
        }
        let _fetching = Fetching(self, path);
        // Read again with the slot held: another caller may have written it since. A file
        // that doesn't open is deleted only now, by its fetcher, so a good file written
        // since the first read is never deleted.
        match read() {
            Ok(t) => return Ok(t),
            Err(None) => {}
            Err(Some(e)) => {
                log::warn!("map: {}: {e}; fetching it again", path.display());
                if let Err(e) = std::fs::remove_file(path) {
                    log::warn!("map: deleting {}: {e}", path.display());
                }
            }
        }
        let raw = fetch()?;
        let t = open(&raw)?;
        if let Err(e) = osrs_sync::write_atomic(path, &raw) {
            log::warn!("map: writing {}: {e}", path.display());
        }
        Ok(t)
    }
}

/// The name of index `index`'s reference table of cache `id` in `ref/`.
fn ref_name(id: u32, index: u32) -> String {
    format!("{id}-{index}.dat")
}

/// The name of group `group` (CRC `crc`) of index `index` in `groups/`.
fn group_name(index: u32, group: u32, crc: u32) -> String {
    format!("{index}-{group}-{crc:08x}.dat")
}

/// The `.dat` files of `ref/` and `groups/` under `map_dir`, as `(sub, name, entry)`.
fn map_files(map_dir: &Path) -> std::io::Result<Vec<(&'static str, String, std::fs::DirEntry)>> {
    let mut out = Vec::new();
    for sub in ["ref", "groups"] {
        let entries = match std::fs::read_dir(map_dir.join(sub)) {
            Ok(e) => e,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        for entry in entries {
            let entry = entry?;
            let Ok(name) = entry.file_name().into_string() else { continue };
            out.push((sub, name, entry));
        }
    }
    Ok(out)
}

/// Deletes the `.dat` files of `ref/` and `groups/` under `map_dir` not named in `keep`
/// (`ref/<name>`, `groups/<name>`). Half-written files are the prune's.
fn delete_unneeded(map_dir: &Path, keep: &HashSet<String>) -> std::io::Result<()> {
    for (sub, name, entry) in map_files(map_dir)? {
        if name.ends_with(".dat") && !keep.contains(&format!("{sub}/{name}")) {
            if let Err(e) = std::fs::remove_file(entry.path()) {
                log::warn!("map: deleting {}: {e}", entry.path().display());
            }
        }
    }
    Ok(())
}

/// `m`'s guard, also after a thread panicked holding it: what it guards stays whole.
fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Dates `path` `now` if it is older than [`TOUCH_AFTER`]; a failure only costs the prune
/// its order.
fn touch(path: &Path, now: SystemTime) {
    let old = std::fs::metadata(path).and_then(|m| m.modified()).is_ok_and(|at| now.duration_since(at).is_ok_and(|age| age > TOUCH_AFTER));
    if old {
        let _ = std::fs::File::options().write(true).open(path).and_then(|f| f.set_modified(now));
    }
}

/// Deletes the oldest map files under `map_dir` (`ref/` and `groups/` together), by
/// modification time, until all take at most `cap` bytes, never one named in `needed`
/// (`ref/<name>`, `groups/<name>`: what the versions drawn from use; when those alone pass
/// the cap, a warning is logged); and half-written files older than a day. Other files are
/// left alone.
fn prune_files(map_dir: &Path, needed: &HashSet<String>, cap: u64) -> std::io::Result<()> {
    let now = SystemTime::now();
    let mut files = Vec::new();
    let mut kept = 0u64;
    for (sub, name, entry) in map_files(map_dir)? {
        let Ok(meta) = entry.metadata() else { continue };
        if !meta.is_file() {
            continue;
        }
        let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        if name.ends_with(".dat") && needed.contains(&format!("{sub}/{name}")) {
            kept += meta.len();
        } else if name.ends_with(".dat") {
            files.push((modified, meta.len(), entry.path()));
        } else if name.ends_with(osrs_sync::TMP_SUFFIX) && now.duration_since(modified).is_ok_and(|age| age > TOUCH_AFTER) {
            // Left over by a write that never finished (one going on is younger).
            if let Err(e) = std::fs::remove_file(entry.path()) {
                log::warn!("pruning {}: {e}", entry.path().display());
            }
        }
    }
    if kept > cap {
        log::warn!("map: the files the map is drawn from take {kept} bytes, more than the {cap} kept; none of them is deleted");
    }
    // Newest first; ties by name, so the same files are kept every time.
    files.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.2.cmp(&b.2)));
    for (_, len, path) in files {
        if kept + len <= cap {
            kept += len;
        } else if let Err(e) = std::fs::remove_file(&path) {
            log::warn!("pruning {}: {e}", path.display());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{def_groups, fake_region, fake_region_files, overlay_file, terrain, FakeFetch, FakeRegion};
    use crate::Tile;

    fn tmp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("bankstander-map-store-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    /// A region whose ground is underlay `u` at one tile, so caches can differ by it.
    fn plain(rx: u8, ry: u8, u: u16) -> FakeRegion {
        fake_region(rx, ry, &[(0, 1, 1, Tile { underlay: Some(u), ..Tile::default() })], &[])
    }

    /// A region the decoder refuses: its terrain ends in two bytes past it.
    fn trailing(rx: u8, ry: u8) -> FakeRegion {
        let mut t = terrain(&[]);
        t.extend([0, 0]);
        fake_region_files(rx, ry, &t, &crate::testutil::locs(&[]))
    }

    fn store(dir: &Path, fetch: &Arc<FakeFetch>) -> Store {
        Store::new(dir, fetch.clone())
    }

    fn good_id(vs: &Versions) -> Option<u32> {
        vs.good.as_ref().map(|v| v.cache_id)
    }

    fn version_file(dir: &Path) -> String {
        std::fs::read_to_string(dir.join("map/version.txt")).unwrap()
    }

    /// A Fetch that must not be asked.
    struct Panics;

    impl Fetch for Panics {
        fn reference_table(&self, cache: u32, index: u32) -> Result<Vec<u8>, Js5Error> {
            panic!("asked for cache {cache} index {index}'s table")
        }
        fn group(&self, cache: u32, index: u32, g: &GroupInfo) -> Result<Vec<u8>, Js5Error> {
            panic!("asked for cache {cache} index {index} group {}", g.id)
        }
    }

    #[test]
    fn first_open_builds_and_caches_the_newest() {
        let dir = tmp_dir("first");
        let fetch = Arc::new(FakeFetch::new());
        fetch.add_cache(7, &def_groups(), &[plain(50, 50, 0)]);
        let vs = store(&dir, &fetch).versions(Some(7)).unwrap();
        assert_eq!((good_id(&vs), vs.previous.is_none(), vs.newest_refused), (Some(7), true, false));
        // 4 tables, 5 definition groups and the probe region.
        assert_eq!((fetch.requests_to(255), fetch.requests(), fetch.requests_to(5)), (4, 10, 1));
        assert_eq!(version_file(&dir), "good 7\n");

        let again = Store::new(&dir, Arc::new(Panics));
        for newest in [Some(7), None] {
            let vs = again.versions(newest).unwrap();
            assert_eq!(good_id(&vs), Some(7));
            assert_eq!(vs.good.as_ref().unwrap().defs.underlay(0), Some(crate::underlay_hsl(0x50A030)));
        }
        let Found::Here { region, older: false, .. } = again.find_region(&again.versions(None).unwrap(), 50, 50).unwrap() else { panic!() };
        assert_eq!(region.tile(0, 1, 1).underlay, Some(0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn regions_are_cached_by_crc() {
        let dir = tmp_dir("crc");
        let fetch = Arc::new(FakeFetch::new());
        fetch.add_cache(7, &def_groups(), &[plain(50, 50, 0), plain(51, 50, 0)]);
        let s = store(&dir, &fetch);
        let vs = s.versions(Some(7)).unwrap();
        for _ in 0..2 {
            assert!(matches!(s.find_region(&vs, 51, 50).unwrap(), Found::Here { older: false, .. }));
        }
        assert_eq!(fetch.requests_to(5), 2, "the probe (50_50), then 51_50 once");

        // Cache 8: 50_50 unchanged, 51_50 changed; the definitions unchanged.
        fetch.add_cache(8, &def_groups(), &[plain(50, 50, 0), plain(51, 50, 1)]);
        let (before, groups_before) = (fetch.requests(), fetch.requests_to(5));
        let vs = s.versions(Some(8)).unwrap();
        assert_eq!((good_id(&vs), vs.previous.as_ref().map(|v| v.cache_id)), (Some(8), Some(7)));
        assert_eq!(version_file(&dir), "good 8\nprevious 7\n");
        for (rx, underlay) in [(50, 0), (51, 1)] {
            let Found::Here { region, version, older: false } = s.find_region(&vs, rx, 50).unwrap() else { panic!() };
            assert_eq!((version.cache_id, region.tile(0, 1, 1).underlay), (8, Some(underlay)));
        }
        assert_eq!(fetch.requests_to(5) - groups_before, 1, "only 51_50, whose CRC changed");
        assert_eq!(fetch.requests() - before, 4 + 1, "cache 8's tables, then 51_50");
        // An older "newest" is not adopted, nor asked for.
        let before = fetch.requests();
        let vs = s.versions(Some(7)).unwrap();
        assert_eq!((good_id(&vs), vs.newest_refused, fetch.requests()), (Some(8), false, before));
        assert_eq!(version_file(&dir), "good 8\nprevious 7\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn newer_cache_that_refuses_keeps_last_good() {
        let dir = tmp_dir("refuses");
        let fetch = Arc::new(FakeFetch::new());
        fetch.add_cache(7, &def_groups(), &[plain(50, 50, 0)]);
        let mut odd = def_groups();
        odd.overlays = osrs_js5::testutil::group(&[&overlay_file(0x2050C0, None, None), &[9, 0]], 1);
        fetch.add_cache(8, &odd, &[plain(50, 50, 0)]);
        let s = store(&dir, &fetch);
        s.versions(Some(7)).unwrap();
        let file = version_file(&dir);
        let vs = s.versions(Some(8)).unwrap();
        assert_eq!((good_id(&vs), vs.newest_refused, vs.previous.is_none()), (Some(7), true, true));
        assert_eq!(version_file(&dir), file);
        // Not tried again this run (not even from disk); a new run (a new Store) tries
        // again.
        std::fs::remove_file(dir.join("map/ref/8-2.dat")).unwrap();
        let before = fetch.requests();
        assert!(s.versions(Some(8)).unwrap().newest_refused);
        assert_eq!(fetch.requests(), before);
        let vs = store(&dir, &fetch).versions(Some(8)).unwrap();
        assert_eq!((good_id(&vs), vs.newest_refused), (Some(7), true));
        assert_eq!(fetch.requests(), before + 1, "cache 8's config table");
        // Refused with no good version: the error, cleanly.
        let empty = tmp_dir("refuses-empty");
        assert!(matches!(store(&empty, &fetch).versions(Some(8)), Err(MapError::Refused(_))));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&empty);
    }

    /// Controller ruling P2: with no good version, a new one must decode the regions on
    /// disk itself (with none, the probe 50_50).
    #[test]
    fn new_version_must_decode_regions_on_disk() {
        let dir = tmp_dir("p2");
        let fetch = Arc::new(FakeFetch::new());
        fetch.add_cache(6, &def_groups(), &[trailing(50, 50)]);
        assert!(matches!(store(&dir, &fetch).versions(Some(6)), Err(MapError::Refused(_))), "the probe is refused");

        fetch.add_cache(7, &def_groups(), &[plain(50, 50, 0), plain(51, 50, 0)]);
        fetch.add_cache(8, &def_groups(), &[plain(50, 50, 0), trailing(51, 50)]);
        let s = store(&dir, &fetch);
        let vs = s.versions(Some(7)).unwrap();
        s.find_region(&vs, 51, 50).unwrap();
        // version.txt lost: no version to draw 51_50 from but 8, which refuses it.
        std::fs::remove_file(dir.join("map/version.txt")).unwrap();
        assert!(matches!(store(&dir, &fetch).versions(Some(8)), Err(MapError::Refused(_))));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn region_refused_in_good_comes_from_previous() {
        let dir = tmp_dir("previous");
        let fetch = Arc::new(FakeFetch::new());
        // 50_50 (the probe) decodes in 7 only; 52_50 in neither.
        fetch.add_cache(7, &def_groups(), &[plain(50, 50, 0), trailing(52, 50)]);
        fetch.add_cache(8, &def_groups(), &[trailing(50, 50), trailing(52, 50)]);
        let s = store(&dir, &fetch);
        s.versions(Some(7)).unwrap();
        // 8 refuses 50_50, but 7 still draws it as the previous version.
        let vs = s.versions(Some(8)).unwrap();
        assert_eq!((good_id(&vs), vs.newest_refused), (Some(8), false));
        let Found::Here { version, older: true, .. } = s.find_region(&vs, 50, 50).unwrap() else { panic!() };
        assert_eq!(version.cache_id, 7);
        assert!(matches!(s.find_region(&vs, 52, 50), Err(MapError::Refused(_))));
        // 9 draws it again.
        fetch.add_cache(9, &def_groups(), &[plain(50, 50, 1)]);
        let vs = s.versions(Some(9)).unwrap();
        assert_eq!(version_file(&dir), "good 9\nprevious 8\n");
        let Found::Here { version, older: false, .. } = s.find_region(&vs, 50, 50).unwrap() else { panic!() };
        assert_eq!(version.cache_id, 9);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A region drawn from the previous version keeps a newer version that refuses it out
    /// (adopting would let the previous version go); one drawn by neither does not.
    #[test]
    fn region_drawn_from_previous_blocks_a_version_refusing_it() {
        let dir = tmp_dir("drawn-previous");
        let fetch = Arc::new(FakeFetch::new());
        fetch.add_cache(7, &def_groups(), &[plain(50, 50, 0), plain(51, 50, 0)]);
        fetch.add_cache(8, &def_groups(), &[plain(50, 50, 0), trailing(51, 50)]);
        fetch.add_cache(9, &def_groups(), &[plain(50, 50, 0), trailing(51, 50)]);
        let s = store(&dir, &fetch);
        s.versions(Some(7)).unwrap();
        let vs = s.versions(Some(8)).unwrap();
        let Found::Here { version, older: true, .. } = s.find_region(&vs, 51, 50).unwrap() else { panic!() };
        assert_eq!(version.cache_id, 7);

        let vs = s.versions(Some(9)).unwrap();
        assert_eq!((good_id(&vs), vs.previous.as_ref().map(|v| v.cache_id), vs.newest_refused), (Some(8), Some(7), true));
        assert_eq!(version_file(&dir), "good 8\nprevious 7\n");
        let Found::Here { version, older: true, .. } = s.find_region(&vs, 51, 50).unwrap() else { panic!() };
        assert_eq!(version.cache_id, 7);

        // Without the previous version, 51_50 is drawn by neither: no reason to keep 8.
        osrs_sync::write_atomic(&dir.join("map/version.txt"), b"good 8\n").unwrap();
        let vs = store(&dir, &fetch).versions(Some(9)).unwrap();
        assert_eq!((good_id(&vs), vs.newest_refused), (Some(9), false));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Going offline while a new version's regions are checked keeps the old one, latching
    /// nothing; a region that can't be fetched is offline.
    #[test]
    fn offline_while_adopting_or_finding_is_offline() {
        let dir = tmp_dir("offline-mid");
        let fetch = Arc::new(FakeFetch::new());
        fetch.add_cache(7, &def_groups(), &[plain(50, 50, 0)]);
        fetch.add_cache(8, &def_groups(), &[plain(50, 50, 1), plain(51, 50, 0)]);
        let s = store(&dir, &fetch);
        s.versions(Some(7)).unwrap();
        fetch.set_offline_to(5, true);
        let vs = s.versions(Some(8)).unwrap();
        assert_eq!((good_id(&vs), vs.newest_refused), (Some(7), false));
        assert_eq!(fetch.requests_to(5), 2, "the probe, then 50_50 in 8");
        let vs = s.versions(Some(8)).unwrap();
        assert_eq!(good_id(&vs), Some(7), "still offline");
        fetch.set_offline_to(5, false);
        let vs = s.versions(Some(8)).unwrap();
        assert_eq!(good_id(&vs), Some(8), "not latched");
        fetch.set_offline_to(5, true);
        assert!(matches!(s.find_region(&vs, 51, 50), Err(MapError::Offline(_))));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A region using a definition its version doesn't have is refused (and kept on disk:
    /// its bytes are right); from the previous version, offline is offline, also when the
    /// previous version itself could not be loaded.
    #[test]
    fn check_refuses_and_previous_offline_is_offline() {
        let dir = tmp_dir("check");
        let fetch = Arc::new(FakeFetch::new());
        let mut one_underlay = def_groups();
        one_underlay.config.groups[0].files = vec![0];
        one_underlay.underlays = crate::testutil::underlay_file(0x50A030); // one file: no trailer
        let uses_1 = fake_region(51, 50, &[(0, 2, 2, Tile { underlay: Some(1), ..Tile::default() })], &[]);
        fetch.add_cache(7, &def_groups(), &[plain(50, 50, 0), plain(51, 50, 1)]);
        fetch.add_cache(8, &one_underlay, &[plain(50, 50, 0), uses_1]);
        let s = store(&dir, &fetch);
        s.versions(Some(7)).unwrap();
        let vs = s.versions(Some(8)).unwrap();
        let good = vs.good.clone().unwrap();
        assert_eq!(good.cache_id, 8);
        let e = s.region_in(&good, 51, 50).unwrap_err();
        assert!(matches!(&e, MapError::Refused(m) if m.contains("unknown underlay 1")), "{e:?}");
        assert!(s.regions_on_disk().contains(&(51, 50)));

        fetch.set_offline_to(5, true);
        assert!(matches!(s.find_region(&vs, 51, 50), Err(MapError::Offline(_))), "7's 51_50 is not on disk");
        fetch.set_offline_to(5, false);
        assert!(matches!(s.find_region(&vs, 51, 50).unwrap(), Found::Here { older: true, .. }));

        // The previous version not loaded (offline): a region the good one refuses is
        // offline, and found once online with the same Versions.
        std::fs::remove_file(dir.join("map/ref/7-2.dat")).unwrap();
        fetch.set_offline(true);
        let s = store(&dir, &fetch);
        let vs = s.versions(None).unwrap();
        assert_eq!((good_id(&vs), vs.previous.is_none(), vs.previous_id), (Some(8), true, Some(7)));
        assert!(matches!(s.find_region(&vs, 51, 50), Err(MapError::Offline(_))));
        fetch.set_offline(false);
        let Found::Here { version, older: true, .. } = s.find_region(&vs, 51, 50).unwrap() else { panic!() };
        assert_eq!(version.cache_id, 7);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn absent_region_is_absent() {
        let dir = tmp_dir("absent");
        let fetch = Arc::new(FakeFetch::new());
        fetch.add_cache(7, &def_groups(), &[plain(50, 50, 0)]);
        let s = store(&dir, &fetch);
        let vs = s.versions(Some(7)).unwrap();
        let before = fetch.requests();
        assert!(matches!(s.find_region(&vs, 10, 10).unwrap(), Found::Absent));
        assert_eq!(fetch.requests(), before);
        let good = vs.good.as_ref().unwrap();
        assert!(good.has_region(50, 50) && !good.has_region(10, 10));
        assert!(s.region_in(good, 10, 10).unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn odd_group_is_refused() {
        let dir = tmp_dir("odd");
        let fetch = Arc::new(FakeFetch::new());
        // As group 25287: 38 files of 3 bytes.
        let files: Vec<[u8; 3]> = (0..38u8).map(|i| [i, 1, 2]).collect();
        let slices: Vec<&[u8]> = files.iter().map(|f| f.as_slice()).collect();
        let odd = FakeRegion { rx: 98, ry: 199, files: (0..38).collect(), data: osrs_js5::testutil::group(&slices, 1) };
        fetch.add_cache(7, &def_groups(), &[plain(50, 50, 0), odd]);
        let s = store(&dir, &fetch);
        let vs = s.versions(Some(7)).unwrap();
        assert!(matches!(s.find_region(&vs, 98, 199), Err(MapError::Refused(_))));
        // Not kept: a refused group is never on disk.
        assert!(!s.regions_on_disk().contains(&(98, 199)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn offline_without_good_is_offline_with_good_is_good() {
        let dir = tmp_dir("offline");
        let fetch = Arc::new(FakeFetch::new());
        fetch.add_cache(7, &def_groups(), &[plain(50, 50, 0)]);
        fetch.add_cache(8, &def_groups(), &[plain(50, 50, 1)]);
        fetch.set_offline(true);
        let s = store(&dir, &fetch);
        assert!(matches!(s.versions(Some(7)), Err(MapError::Offline(_))));
        assert!(matches!(s.versions(None), Err(MapError::Offline(_))), "no newest known, nothing on disk");
        // No latch: online again, the same Store builds it.
        fetch.set_offline(false);
        assert_eq!(good_id(&s.versions(Some(7)).unwrap()), Some(7));
        fetch.set_offline(true);
        let s = store(&dir, &fetch);
        let vs = s.versions(Some(8)).unwrap();
        assert_eq!((good_id(&vs), vs.newest_refused), (Some(7), false));
        assert_eq!(version_file(&dir), "good 7\n");
        // Online again, 8 is adopted by the same Store.
        fetch.set_offline(false);
        assert_eq!(good_id(&s.versions(Some(8)).unwrap()), Some(8));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bad_cached_file_is_fetched_again() {
        let dir = tmp_dir("bad");
        let fetch = Arc::new(FakeFetch::new());
        fetch.add_cache(7, &def_groups(), &[plain(50, 50, 0)]);
        store(&dir, &fetch).versions(Some(7)).unwrap();
        let groups = dir.join("map/groups");
        let region = std::fs::read_dir(&groups).unwrap().map(|e| e.unwrap().path()).find(|p| p.file_name().unwrap().to_str().unwrap().starts_with("5-")).unwrap();
        let good = std::fs::read(&region).unwrap();
        let mut bad = good.clone();
        let last = bad.len() - 1;
        bad[last] ^= 0xFF;
        std::fs::write(&region, &bad).unwrap();
        // A reference table that doesn't decode, too.
        let table = dir.join("map/ref/7-5.dat");
        std::fs::write(&table, b"junk").unwrap();

        let s = store(&dir, &fetch);
        let before = (fetch.requests_to(5), fetch.requests_to(255));
        let vs = s.versions(None).unwrap();
        assert!(matches!(s.find_region(&vs, 50, 50).unwrap(), Found::Here { older: false, .. }));
        assert_eq!((fetch.requests_to(5) - before.0, fetch.requests_to(255) - before.1), (1, 1));
        assert_eq!(std::fs::read(&region).unwrap(), good, "written again whole");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Two callers find one cached file corrupt: the second, having read the corrupt
    /// bytes before the first fetched and wrote a good file, must not delete that good file
    /// (and fetch it again): a file is deleted only by the caller about to fetch it, once it
    /// is sure no one has written it meanwhile.
    #[test]
    fn a_corrupt_file_is_deleted_only_by_its_fetcher() {
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        let dir = tmp_dir("corrupt-twice");
        let fetch = Arc::new(FakeFetch::new());
        fetch.add_cache(7, &def_groups(), &[plain(50, 50, 0), plain(51, 50, 0)]);
        let s = Arc::new(store(&dir, &fetch));
        let vs = s.versions(Some(7)).unwrap();
        s.find_region(&vs, 51, 50).unwrap();
        let region = dir.join("map").join(region_file(vs.good.as_ref().unwrap(), 51, 50));
        let good = std::fs::read(&region).unwrap();
        let mut bad = good.clone();
        let last = bad.len() - 1;
        bad[last] ^= 0xFF;
        std::fs::write(&region, &bad).unwrap();
        // The first caller to read the corrupt file (B) parks right after, until let go.
        let (parked, go) = (Arc::new(AtomicUsize::new(0)), Arc::new((Mutex::new(false), std::sync::Condvar::new())));
        let calls = Arc::new(AtomicUsize::new(0));
        {
            let (parked, go, calls) = (parked.clone(), go.clone(), calls.clone());
            *lock(&s.bad_read) = Some(Arc::new(move || {
                if calls.fetch_add(1, SeqCst) == 0 {
                    parked.store(1, SeqCst);
                    let (m, c) = &*go;
                    let open = c.wait_timeout_while(m.lock().unwrap(), Duration::from_secs(10), |o| !*o).unwrap().0;
                    assert!(*open, "never let go");
                }
            }));
        }
        let base = fetch.requests_to(5);
        let b = {
            let (s, vs) = (s.clone(), vs.clone());
            std::thread::spawn(move || s.find_region(&vs, 51, 50))
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while parked.load(SeqCst) == 0 {
            assert!(std::time::Instant::now() < deadline, "B never read the corrupt file");
            std::thread::sleep(Duration::from_millis(2));
        }
        // A: fetches and writes the good file while B is parked.
        assert!(matches!(s.find_region(&vs, 51, 50).unwrap(), Found::Here { older: false, .. }));
        assert_eq!(std::fs::read(&region).unwrap(), good);
        *go.0.lock().unwrap() = true;
        go.1.notify_all();
        assert!(matches!(b.join().unwrap(), Ok(Found::Here { older: false, .. })));
        assert_eq!(fetch.requests_to(5) - base, 1, "fetched once: B read A's good file, never deleted it");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Region 51_50's requests wait until the test opens them; `entered` counts them.
    struct HeldRegion {
        inner: Arc<FakeFetch>,
        open: Mutex<bool>,
        changed: std::sync::Condvar,
        entered: std::sync::atomic::AtomicUsize,
    }

    impl Fetch for HeldRegion {
        fn reference_table(&self, cache: u32, index: u32) -> Result<Vec<u8>, Js5Error> {
            self.inner.reference_table(cache, index)
        }
        fn group(&self, cache: u32, index: u32, g: &GroupInfo) -> Result<Vec<u8>, Js5Error> {
            if index == MAPS && g.id == region_id(51, 50) {
                self.entered.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let open = self.open.lock().unwrap();
                let (open, _) = self.changed.wait_timeout_while(open, Duration::from_secs(10), |o| !*o).unwrap();
                assert!(*open, "never let through");
            }
            self.inner.group(cache, index, g)
        }
    }

    /// The whole-map download and the map view wanting one region at once: it is fetched
    /// once, the second caller waiting for the first and reading its file (two writes of
    /// one file collided on its temporary name, a false "couldn't save").
    #[test]
    fn a_group_wanted_twice_at_once_is_fetched_once() {
        use std::sync::atomic::Ordering::SeqCst;
        let dir = tmp_dir("once");
        let inner = Arc::new(FakeFetch::new());
        inner.add_cache(7, &def_groups(), &[plain(50, 50, 0), plain(51, 50, 0)]);
        let fetch = Arc::new(HeldRegion { inner: inner.clone(), open: Mutex::new(false), changed: std::sync::Condvar::new(), entered: Default::default() });
        let s = Arc::new(Store::new(&dir, fetch.clone()));
        let vs = s.versions(Some(7)).unwrap();
        let base = inner.requests_to(5);
        let find = || {
            let (s, vs) = (s.clone(), vs.clone());
            std::thread::spawn(move || s.find_region(&vs, 51, 50))
        };
        let wait = |what: &str, done: &dyn Fn() -> bool| {
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            while !done() {
                assert!(std::time::Instant::now() < deadline, "{what}");
                std::thread::sleep(Duration::from_millis(2));
            }
        };
        let first = find();
        wait("the first request held", &|| fetch.entered.load(SeqCst) == 1);
        let second = find();
        wait("the second caller waiting or asking", &|| s.waiting_for_test() == 1 || fetch.entered.load(SeqCst) == 2);
        *fetch.open.lock().unwrap() = true;
        fetch.changed.notify_all();
        for t in [first, second] {
            assert!(matches!(t.join().unwrap(), Ok(Found::Here { older: false, .. })));
        }
        assert_eq!((fetch.entered.load(SeqCst), inner.requests_to(5) - base), (1, 1), "fetched once");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A second caller waits only so long for another's fetch of the same file (one that
    /// hangs on a network just left, say): then it is offline, without asking or touching
    /// the file, and frees its worker; the first fetch still writes it, once (MP-1, round 5).
    #[test]
    fn a_wait_for_another_callers_fetch_runs_out() {
        use std::sync::atomic::Ordering::SeqCst;
        let dir = tmp_dir("patience");
        let inner = Arc::new(FakeFetch::new());
        inner.add_cache(7, &def_groups(), &[plain(50, 50, 0), plain(51, 50, 0)]);
        let fetch = Arc::new(HeldRegion { inner: inner.clone(), open: Mutex::new(false), changed: std::sync::Condvar::new(), entered: Default::default() });
        let s = Arc::new(Store::new(&dir, fetch.clone()).with_patience(Duration::from_millis(200)));
        let vs = s.versions(Some(7)).unwrap();
        let base = inner.requests_to(5);
        let first = {
            let (s, vs) = (s.clone(), vs.clone());
            std::thread::spawn(move || s.find_region(&vs, 51, 50))
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while fetch.entered.load(SeqCst) == 0 {
            assert!(std::time::Instant::now() < deadline, "the first request held");
            std::thread::sleep(Duration::from_millis(2));
        }
        let asked = std::time::Instant::now();
        let second = s.find_region(&vs, 51, 50);
        assert!(matches!(second, Err(MapError::Offline(_))), "{second:?}");
        assert!(asked.elapsed() < Duration::from_secs(5), "{:?}", asked.elapsed());
        assert_eq!(s.waiting_for_test(), 0);
        *fetch.open.lock().unwrap() = true;
        fetch.changed.notify_all();
        assert!(matches!(first.join().unwrap(), Ok(Found::Here { older: false, .. })));
        assert!(matches!(s.find_region(&vs, 51, 50), Ok(Found::Here { older: false, .. })), "read from disk");
        assert_eq!((fetch.entered.load(SeqCst), inner.requests_to(5) - base), (1, 1), "fetched once");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The first reference-table request of cache 7 waits until `open`.
    struct HeldTable {
        inner: Arc<FakeFetch>,
        open: Mutex<bool>,
        changed: std::sync::Condvar,
        entered: std::sync::atomic::AtomicUsize,
    }

    impl Fetch for HeldTable {
        fn reference_table(&self, cache: u32, index: u32) -> Result<Vec<u8>, Js5Error> {
            if self.entered.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                let open = self.open.lock().unwrap();
                let (open, _) = self.changed.wait_timeout_while(open, Duration::from_secs(10), |o| !*o).unwrap();
                assert!(*open, "never let through");
            }
            self.inner.reference_table(cache, index)
        }
        fn group(&self, cache: u32, index: u32, g: &GroupInfo) -> Result<Vec<u8>, Js5Error> {
            self.inner.group(cache, index, g)
        }
    }

    /// Only a region group's wait is bounded: tables and definitions (up to MBs, slow on a
    /// slow link) are waited for whole, so building a version alongside another caller
    /// never ends offline while the network is up (round-5 review, Minor 2).
    #[test]
    fn a_wait_for_a_table_is_not_bounded() {
        use std::sync::atomic::Ordering::SeqCst;
        let dir = tmp_dir("patience-table");
        let inner = Arc::new(FakeFetch::new());
        inner.add_cache(7, &def_groups(), &[plain(50, 50, 0)]);
        let fetch = Arc::new(HeldTable { inner: inner.clone(), open: Mutex::new(false), changed: std::sync::Condvar::new(), entered: Default::default() });
        let s = Arc::new(Store::new(&dir, fetch.clone()).with_patience(Duration::from_millis(50)));
        let build = || {
            let s = s.clone();
            std::thread::spawn(move || s.version(7).map(|v| v.cache_id))
        };
        let first = build();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while fetch.entered.load(SeqCst) == 0 {
            assert!(std::time::Instant::now() < deadline, "the first table request held");
            std::thread::sleep(Duration::from_millis(2));
        }
        let second = build();
        while s.waiting_for_test() == 0 {
            assert!(std::time::Instant::now() < deadline, "the second caller waiting");
            std::thread::sleep(Duration::from_millis(2));
        }
        // Well past the patience.
        std::thread::sleep(Duration::from_millis(300));
        *fetch.open.lock().unwrap() = true;
        fetch.changed.notify_all();
        assert_eq!(first.join().unwrap().unwrap(), 7);
        assert_eq!(second.join().unwrap().unwrap(), 7, "waited, not offline");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What a whole-map download read of a version is kept in `read.txt`, one line a
    /// region, for that version only: another version's starts it afresh, and a torn last
    /// line is skipped (PR-2, round 5).
    #[test]
    fn regions_read_are_kept_on_disk_by_version() {
        let dir = tmp_dir("read-txt");
        let s = store(&dir, &Arc::new(FakeFetch::new()));
        assert!(s.read_so_far(7).is_empty(), "no file");
        s.note_read(7, (50, 50), false);
        s.note_read(7, (56, 50), true);
        let again = store(&dir, &Arc::new(FakeFetch::new()));
        assert_eq!(again.read_so_far(7), HashMap::from([((50, 50), false), ((56, 50), true)]));
        assert!(again.read_so_far(8).is_empty(), "another version's");
        again.note_read(8, (51, 50), false);
        assert!(again.read_so_far(7).is_empty(), "started afresh for 8");
        assert_eq!(again.read_so_far(8), HashMap::from([((51, 50), false)]));
        // Cut short mid-line: the whole lines still count.
        let mut f = std::fs::OpenOptions::new().append(true).open(dir.join("map/read.txt")).unwrap();
        std::io::Write::write_all(&mut f, b"52 5").unwrap();
        assert_eq!(again.read_so_far(8), HashMap::from([((51, 50), false)]));
        // The next run's first line goes on a line of its own, never joined to the torn one.
        let next = store(&dir, &Arc::new(FakeFetch::new()));
        next.note_read(8, (53, 50), true);
        assert_eq!(next.read_so_far(8), HashMap::from([((51, 50), false), ((53, 50), true)]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prune_keeps_newest_under_cap() {
        let dir = tmp_dir("prune");
        assert!(prune_files(&dir.join("map"), &HashSet::new(), 10).is_ok(), "no folder yet is nothing to prune");
        let map = dir.join("map");
        let base = SystemTime::now() - Duration::from_secs(3600);
        let file = |name: &str, len: usize, age_s: u64| {
            let p = map.join(name);
            osrs_sync::write_atomic(&p, &vec![7u8; len]).unwrap();
            std::fs::File::options().write(true).open(&p).unwrap().set_modified(base - Duration::from_secs(age_s)).unwrap();
        };
        file("groups/5-12850-00000001.dat", 400, 0); // newest
        file("ref/7-5.dat", 400, 10);
        file("groups/2-1-00000002.dat", 400, 20); // over the cap
        file("ref/7-2.dat", 100, 30); // fits, but older than one that didn't
        file("groups/notes.txt", 5000, 40); // not ours
        file("version.txt", 5000, 40); // not in ref/ or groups/
        file("groups/5-12851-00000003.dat.osrs-tmp", 10, 0); // a write going on
        file("ref/7-8.dat.osrs-tmp", 10, 25 * 3600); // left over
        prune_files(&map, &HashSet::new(), 1000).unwrap();
        let mut left: Vec<String> = Vec::new();
        for sub in ["", "ref", "groups"] {
            for e in std::fs::read_dir(map.join(sub)).unwrap() {
                let e = e.unwrap();
                if e.file_type().unwrap().is_file() {
                    left.push(format!("{sub}/{}", e.file_name().into_string().unwrap()));
                }
            }
        }
        left.sort();
        let want = ["/version.txt", "groups/5-12850-00000001.dat", "groups/5-12851-00000003.dat.osrs-tmp", "groups/notes.txt", "ref/7-2.dat", "ref/7-5.dat"];
        assert_eq!(left, want);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The files of `ref/` and `groups/`, as `ref/<name>` and `groups/<name>`.
    fn map_files(dir: &Path) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        for sub in ["ref", "groups"] {
            for e in std::fs::read_dir(dir.join("map").join(sub)).into_iter().flatten() {
                out.insert(format!("{sub}/{}", e.unwrap().file_name().into_string().unwrap()));
            }
        }
        out
    }

    /// Region (`rx`, `ry`)'s file in version `v`.
    fn region_file(v: &Version, rx: u8, ry: u8) -> String {
        let g = v.regions.group(region_id(rx, ry)).unwrap();
        format!("groups/5-{}-{:08x}.dat", g.id, g.crc)
    }

    /// Every region of `vs`'s good version found, as a whole-map download does: those it
    /// refuses (drawn from the previous version, or by neither).
    fn download_all(s: &Store, vs: &Versions) -> BTreeSet<(u8, u8)> {
        let mut refused = BTreeSet::new();
        for (rx, ry) in vs.good.as_ref().unwrap().regions() {
            match s.find_region(vs, rx, ry) {
                Ok(Found::Here { older: false, .. }) => {}
                Ok(Found::Here { older: true, .. }) | Err(MapError::Refused(_)) => {
                    refused.insert((rx, ry));
                }
                other => panic!("{rx}_{ry}: {other:?}"),
            }
        }
        refused
    }

    #[test]
    fn regions_and_on_disk_by_crc() {
        let dir = tmp_dir("on-disk");
        let fetch = Arc::new(FakeFetch::new());
        fetch.add_cache(7, &def_groups(), &[plain(51, 50, 0), plain(50, 50, 0)]);
        fetch.add_cache(8, &def_groups(), &[plain(50, 50, 0), plain(51, 50, 1)]);
        let s = store(&dir, &fetch);
        let vs = s.versions(Some(7)).unwrap();
        let v7 = vs.good.clone().unwrap();
        assert_eq!(v7.regions(), [(50, 50), (51, 50)]);
        assert!(s.on_disk(&v7, 50, 50), "the probe");
        assert!(!s.on_disk(&v7, 51, 50) && !s.on_disk(&v7, 10, 10));
        s.find_region(&vs, 51, 50).unwrap();
        assert!(s.on_disk(&v7, 51, 50));
        // Cache 8 changed 51_50: 7's file is not 8's.
        let v8 = s.version(8).unwrap();
        assert!(s.on_disk(&v8, 50, 50) && !s.on_disk(&v8, 51, 50));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Cache 7: 50_50, 51_50 and 52_50; cache 8: 50_50 unchanged (one file for both),
    /// 51_50 changed, 52_50 refused, 53_50 new and 54_50 new and refused. In `dir`, 7's whole map, then 8
    /// adopted (7 the previous version), and a stray region file no version lists.
    fn seven_then_eight(dir: &Path) -> (Store, Arc<FakeFetch>, Versions, Arc<Version>) {
        let fetch = Arc::new(FakeFetch::new());
        fetch.add_cache(7, &def_groups(), &[plain(50, 50, 0), plain(51, 50, 0), plain(52, 50, 0)]);
        fetch.add_cache(8, &def_groups(), &[plain(50, 50, 0), plain(51, 50, 1), trailing(52, 50), plain(53, 50, 0), trailing(54, 50)]);
        let s = store(dir, &fetch);
        let vs = s.versions(Some(7)).unwrap();
        assert!(download_all(&s, &vs).is_empty());
        let v7 = vs.good.clone().unwrap();
        osrs_sync::write_atomic(&dir.join("map/groups/5-99-00000001.dat"), b"stray").unwrap();
        let vs = s.versions(Some(8)).unwrap();
        assert_eq!((good_id(&vs), vs.previous_id), (Some(8), Some(7)));
        (s, fetch, vs, v7)
    }

    /// After a whole-map download of cache 8, what only 7 used is gone, a file both use
    /// stays, and 52_50, which 8 refuses, is still drawn from 7's kept file (and 7's
    /// tables), with no request.
    #[test]
    fn drop_old_keeps_shared_files_and_the_previous_for_refused_regions() {
        let dir = tmp_dir("drop-old");
        let (s, fetch, vs, v7) = seven_then_eight(&dir);
        let refused = download_all(&s, &vs);
        assert_eq!(refused, BTreeSet::from([(52, 50), (54, 50)]));
        let v8 = vs.good.clone().unwrap();
        assert_eq!(region_file(&v7, 50, 50), region_file(&v8, 50, 50), "one file for both");
        let before = map_files(&dir);
        assert!(before.contains(&region_file(&v7, 51, 50)));
        assert!(s.drop_old(&vs, &refused).unwrap());
        let after = map_files(&dir);
        let gone: BTreeSet<String> = before.difference(&after).cloned().collect();
        assert_eq!(gone, BTreeSet::from([region_file(&v7, 51, 50), "groups/5-99-00000001.dat".to_string()]));
        assert!(after.contains(&region_file(&v7, 52, 50)) && after.contains("ref/7-5.dat"), "7 still draws 52_50");
        assert_eq!(version_file(&dir), "good 8\nprevious 7\n");
        assert_eq!(s.whole(), Some(Whole { cache_id: 8, refused }));
        // A refused region is never kept, so 8's 52_50 is asked for again: the only request.
        let again = Store::new(&dir, fetch.clone());
        let before = fetch.requests();
        let vs = again.versions(None).unwrap();
        for (rx, id, older) in [(50, 8, false), (51, 8, false), (52, 7, true), (53, 8, false)] {
            let Found::Here { version, older: o, .. } = again.find_region(&vs, rx, 50).unwrap() else { panic!("{rx}_50") };
            assert_eq!((version.cache_id, o), (id, older), "{rx}_50");
        }
        assert_eq!(fetch.requests() - before, 1, "8's 52_50 alone");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Cache 7: 50_50 and 51_50; cache 8: 50_50 unchanged, 51_50 changed. In `dir`, 7's
    /// whole map, then 8 adopted.
    fn seven_then_eight_all_read(dir: &Path) -> (Store, Arc<FakeFetch>, Versions, Arc<Version>) {
        let fetch = Arc::new(FakeFetch::new());
        fetch.add_cache(7, &def_groups(), &[plain(50, 50, 0), plain(51, 50, 0)]);
        fetch.add_cache(8, &def_groups(), &[plain(50, 50, 0), plain(51, 50, 1)]);
        let s = store(dir, &fetch);
        let vs = s.versions(Some(7)).unwrap();
        download_all(&s, &vs);
        let v7 = vs.good.clone().unwrap();
        let vs = s.versions(Some(8)).unwrap();
        (s, fetch, vs, v7)
    }

    /// Every region of 8 reads: the previous version goes whole (its tables, its files
    /// and its line in version.txt). Before the download is whole, nothing is deleted.
    #[test]
    fn drop_old_without_refusals_lets_the_previous_version_go() {
        let dir = tmp_dir("drop-old-all");
        let fetch = Arc::new(FakeFetch::new());
        fetch.add_cache(7, &def_groups(), &[plain(50, 50, 0), plain(51, 50, 0), plain(52, 50, 0)]);
        fetch.add_cache(8, &def_groups(), &[plain(50, 50, 0), plain(51, 50, 1), plain(52, 50, 1)]);
        let s = store(&dir, &fetch);
        let vs = s.versions(Some(7)).unwrap();
        download_all(&s, &vs);
        // Adopting checks every region on disk, so 7's three are fetched in 8: delete one
        // as if pruned, so 8's map is not whole yet.
        let vs = s.versions(Some(8)).unwrap();
        let v8 = vs.good.clone().unwrap();
        std::fs::remove_file(dir.join("map").join(region_file(&v8, 52, 50))).unwrap();
        let before = map_files(&dir);
        assert!(!s.drop_old(&vs, &BTreeSet::new()).unwrap(), "52_50 of 8 is not on disk");
        assert_eq!((map_files(&dir), s.whole()), (before, None), "nothing deleted or marked");
        assert_eq!(version_file(&dir), "good 8\nprevious 7\n");
        assert!(download_all(&s, &vs).is_empty());
        assert!(s.drop_old(&vs, &BTreeSet::new()).unwrap());
        assert_eq!(version_file(&dir), "good 8\n");
        let refs = ["ref/8-2.dat", "ref/8-5.dat", "ref/8-8.dat", "ref/8-9.dat"].map(String::from);
        let mut want: BTreeSet<String> = refs.into_iter().collect();
        want.extend([(50, 50), (51, 50), (52, 50)].map(|(rx, ry)| region_file(&v8, rx, ry)));
        let files = map_files(&dir);
        let groups: BTreeSet<String> = files.iter().filter(|f| !f.starts_with("groups/5-")).filter(|f| f.starts_with("groups/")).cloned().collect();
        assert_eq!(groups.len(), 5, "the definitions: {groups:?}");
        want.extend(groups);
        assert_eq!(files, want, "only what 8 uses");
        assert_eq!(s.whole(), Some(Whole { cache_id: 8, refused: BTreeSet::new() }));
        let again = Store::new(&dir, Arc::new(Panics));
        let vs = again.versions(None).unwrap();
        assert!(vs.previous_id.is_none());
        assert!(download_all(&again, &vs).is_empty(), "all read with no request");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A clean-up cut short (the app killed) after any of its deletions leaves a cache
    /// that draws everything with no request: version.txt is written first, and only
    /// files it no longer needs are deleted.
    #[test]
    fn a_partly_done_drop_old_leaves_a_usable_cache() {
        for refusals in [true, false] {
            let (done, cut) = (tmp_dir(&format!("cut-done-{refusals}")), tmp_dir(&format!("cut-short-{refusals}")));
            let setup = |dir: &Path| {
                let (s, f, vs, _) = if refusals { seven_then_eight(dir) } else { seven_then_eight_all_read(dir) };
                (s, f, vs)
            };
            let (s, _, vs) = setup(&done);
            let refused = download_all(&s, &vs);
            let before = map_files(&done);
            assert!(s.drop_old(&vs, &refused).unwrap());
            let gone: Vec<String> = before.difference(&map_files(&done)).cloned().collect();
            assert!(!gone.is_empty());
            for keep_every in [2, 3] {
                let _ = std::fs::remove_dir_all(&cut);
                let (s, fetch, vs) = setup(&cut);
                download_all(&s, &vs);
                std::fs::copy(done.join("map/version.txt"), cut.join("map/version.txt")).unwrap();
                for f in gone.iter().step_by(keep_every) {
                    std::fs::remove_file(cut.join("map").join(f)).unwrap();
                }
                // Asked for: only the refused regions, never kept (see above).
                let again = Store::new(&cut, fetch.clone());
                let before = fetch.requests();
                let vs = again.versions(None).unwrap();
                assert_eq!(download_all(&again, &vs), refused, "refusals {refusals}, every {keep_every}");
                assert_eq!(fetch.requests() - before, refused.len(), "refusals {refusals}, every {keep_every}");
            }
            let _ = std::fs::remove_dir_all(&done);
            let _ = std::fs::remove_dir_all(&cut);
        }
    }

    /// The prune deletes what neither the good nor the previous version needs before
    /// anything they need, even when what they need is older.
    #[test]
    fn prune_deletes_unneeded_files_before_needed_ones() {
        let dir = tmp_dir("prune-versions");
        let fetch = Arc::new(FakeFetch::new());
        // 50_50 differs in each; 51_50 is one file for all three.
        let other = fake_region(50, 50, &[(0, 3, 3, Tile { underlay: Some(1), ..Tile::default() })], &[]);
        for (id, r) in [(6, other), (7, plain(50, 50, 0)), (8, plain(50, 50, 1))] {
            fetch.add_cache(id, &def_groups(), &[r, plain(51, 50, 0)]);
        }
        let s = store(&dir, &fetch);
        for id in [6, 7, 8] {
            let vs = s.versions(Some(id)).unwrap();
            download_all(&s, &vs);
        }
        let vs = s.versions(None).unwrap();
        assert_eq!((good_id(&vs), vs.previous_id), (Some(8), Some(7)));
        let v6 = s.version(6).unwrap();
        let unneeded: BTreeSet<String> = ["ref/6-2.dat", "ref/6-5.dat", "ref/6-8.dat", "ref/6-9.dat"].map(String::from).into_iter().chain([region_file(&v6, 50, 50)]).collect();
        let all = map_files(&dir);
        let needed: BTreeSet<String> = all.difference(&unneeded).cloned().collect();
        // What is needed is older than what is not.
        let now = SystemTime::now();
        let mut needed_bytes = 0;
        for f in &all {
            let p = dir.join("map").join(f);
            let age = if needed.contains(f) { 3 * 24 * 3600 } else { 60 };
            std::fs::File::options().write(true).open(&p).unwrap().set_modified(now - Duration::from_secs(age)).unwrap();
            if needed.contains(f) {
                needed_bytes += std::fs::metadata(&p).unwrap().len();
            }
        }
        // Versions no longer those of version.txt (7 alone): nothing is known unneeded.
        let stale = Versions { good: Some(s.version(7).unwrap()), ..Versions::default() };
        s.prune(&stale, u64::MAX).unwrap();
        assert_eq!(map_files(&dir), all);
        s.prune(&vs, needed_bytes).unwrap();
        assert_eq!(map_files(&dir), needed);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The cap never deletes a file the versions drawn from need, even the oldest (an
    /// update's unchanged regions keep their first date): it deletes only files no version
    /// in use needs, and logs when what is needed alone passes it. Here the prune knows
    /// nothing unneeded (the newest refused: its files kept for the next try) and the cap
    /// is tiny.
    #[test]
    fn the_cap_never_deletes_what_the_versions_drawn_need() {
        let dir = tmp_dir("cap-needed");
        let (s, _, vs, v7) = seven_then_eight_all_read(&dir);
        osrs_sync::write_atomic(&dir.join("map/groups/5-99-00000001.dat"), b"stray").unwrap();
        let mut needed = HashSet::new();
        vs.good.as_ref().unwrap().files(|_, _| true, &mut needed);
        vs.previous.as_ref().unwrap().files(|_, _| true, &mut needed);
        let needed: BTreeSet<String> = needed.into_iter().filter(|f| dir.join("map").join(f).is_file()).collect();
        let stray = "groups/5-99-00000001.dat".to_string();
        let all = map_files(&dir);
        assert!(all.contains(&stray) && !needed.contains(&stray));
        assert!(needed.contains(&region_file(&v7, 51, 50)) && needed.contains(&region_file(vs.good.as_ref().unwrap(), 51, 50)));
        // What is needed is older than the stray file.
        let now = SystemTime::now();
        for f in &all {
            let age = if needed.contains(f) { 3 * 24 * 3600 } else { 60 };
            std::fs::File::options().write(true).open(dir.join("map").join(f)).unwrap().set_modified(now - Duration::from_secs(age)).unwrap();
        }
        let refused = Versions { newest_refused: true, ..vs.clone() };
        s.prune(&refused, 1).unwrap();
        assert_eq!(map_files(&dir), needed, "only the stray file goes");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The cap keeps the files of versions it has no `Version` of: the previous one, when it
    /// couldn't be built (offline, a table of its own gone), and a refused newest one, kept
    /// for the next try. Only the stray file goes, however small the cap.
    #[test]
    fn the_cap_keeps_the_files_of_versions_not_built() {
        let dir = tmp_dir("cap-unbuilt-previous");
        let (_, fetch, _, v7) = seven_then_eight_all_read(&dir);
        std::fs::remove_file(dir.join("map/ref").join(ref_name(7, SPRITES))).unwrap();
        fetch.set_offline(true);
        let s = store(&dir, &fetch);
        let vs = s.versions(None).unwrap();
        assert_eq!((good_id(&vs), vs.previous.is_none(), vs.previous_id), (Some(8), true, Some(7)));
        osrs_sync::write_atomic(&dir.join("map/groups/5-99-00000001.dat"), b"stray").unwrap();
        let mut files = map_files(&dir);
        assert!(files.contains(&region_file(&v7, 51, 50)) && files.contains("ref/7-5.dat"));
        s.prune(&vs, 1).unwrap();
        files.remove("groups/5-99-00000001.dat");
        assert_eq!(map_files(&dir), files, "7's own tables and region kept");
        let _ = std::fs::remove_dir_all(&dir);

        let dir = tmp_dir("cap-refused-newest");
        let fetch = Arc::new(FakeFetch::new());
        fetch.add_cache(7, &def_groups(), &[plain(50, 50, 0)]);
        let mut odd = def_groups();
        odd.overlays = osrs_js5::testutil::group(&[&overlay_file(0x2050C0, None, None), &[9, 0]], 1);
        fetch.add_cache(8, &odd, &[plain(50, 50, 0)]);
        let s = store(&dir, &fetch);
        s.versions(Some(7)).unwrap();
        let vs = s.versions(Some(8)).unwrap();
        assert!(vs.newest_refused);
        osrs_sync::write_atomic(&dir.join("map/groups/5-99-00000001.dat"), b"stray").unwrap();
        let mut files = map_files(&dir);
        assert!(files.contains("ref/8-2.dat"));
        s.prune(&vs, 1).unwrap();
        files.remove("groups/5-99-00000001.dat");
        assert_eq!(map_files(&dir), files, "8's tables and its own definitions kept");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Offline, a region the last whole-map download found refused is drawn from the
    /// previous version's kept file (one the previous version lacks has no picture), not
    /// offline; online it is asked for again as ever.
    #[test]
    fn refused_regions_draw_offline_from_the_previous_versions_kept_file() {
        let dir = tmp_dir("refused-offline");
        let (s, fetch, vs, _) = seven_then_eight(&dir);
        let refused = download_all(&s, &vs);
        assert!(s.drop_old(&vs, &refused).unwrap());
        fetch.set_offline_to(5, true);
        let again = Store::new(&dir, fetch.clone());
        let vs = again.versions(None).unwrap();
        let Found::Here { version, older: true, .. } = again.find_region(&vs, 52, 50).unwrap() else { panic!("52_50 offline") };
        assert_eq!(version.cache_id, 7);
        assert!(matches!(again.find_region(&vs, 54, 50), Err(MapError::Refused(_))), "54_50: refused in 8, not in 7");
        assert!(matches!(again.find_region(&vs, 53, 50).unwrap(), Found::Here { older: false, .. }), "on disk");
        // A region refused that the download didn't record is offline, as before.
        std::fs::remove_file(dir.join("map/whole.txt")).unwrap();
        let again = Store::new(&dir, fetch.clone());
        let vs = again.versions(None).unwrap();
        assert!(matches!(again.find_region(&vs, 52, 50), Err(MapError::Offline(_))));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `drop_old` with versions no longer those of version.txt (a newer one adopted
    /// meanwhile) writes and deletes nothing.
    #[test]
    fn drop_old_does_nothing_when_version_txt_names_another_version() {
        let dir = tmp_dir("drop-old-stale");
        let fetch = Arc::new(FakeFetch::new());
        fetch.add_cache(7, &def_groups(), &[plain(50, 50, 0), plain(51, 50, 0)]);
        fetch.add_cache(8, &def_groups(), &[plain(50, 50, 0), plain(51, 50, 1)]);
        let s = store(&dir, &fetch);
        let vs7 = s.versions(Some(7)).unwrap();
        assert!(download_all(&s, &vs7).is_empty());
        let vs8 = s.versions(Some(8)).unwrap();
        assert!(download_all(&s, &vs8).is_empty());
        let (files, text) = (map_files(&dir), version_file(&dir));
        assert!(!s.drop_old(&vs7, &BTreeSet::new()).unwrap());
        assert_eq!((map_files(&dir), version_file(&dir), s.whole()), (files, text, None));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The app killed after `drop_old` recorded the download but before its clean-up was
    /// done: the next prune finishes it, as `drop_old` would have.
    #[test]
    fn the_prune_finishes_an_interrupted_clean_up() {
        for refusals in [true, false] {
            let (done, cut) = (tmp_dir(&format!("finish-done-{refusals}")), tmp_dir(&format!("finish-cut-{refusals}")));
            let setup = |dir: &Path| {
                let (s, _, vs, _) = if refusals { seven_then_eight(dir) } else { seven_then_eight_all_read(dir) };
                let refused = download_all(&s, &vs);
                (s, refused)
            };
            let (s, refused) = setup(&done);
            assert!(s.drop_old(&s.versions(None).unwrap(), &refused).unwrap());
            drop(s);
            // Cut short right after whole.txt was written: nothing else done.
            drop(setup(&cut));
            std::fs::copy(done.join("map/whole.txt"), cut.join("map/whole.txt")).unwrap();
            let again = Store::new(&cut, Arc::new(Panics));
            let vs = again.versions(None).unwrap();
            again.prune(&vs, u64::MAX).unwrap();
            assert_eq!(map_files(&cut), map_files(&done), "refusals {refusals}");
            assert_eq!(version_file(&cut), version_file(&done), "refusals {refusals}");
            let _ = std::fs::remove_dir_all(&done);
            let _ = std::fs::remove_dir_all(&cut);
        }
    }

    /// A newest version refused this run keeps its files: it is tried again next run
    /// without fetching them all again.
    #[test]
    fn the_prune_keeps_a_refused_newest_versions_files() {
        let dir = tmp_dir("prune-refused-newest");
        let fetch = Arc::new(FakeFetch::new());
        fetch.add_cache(7, &def_groups(), &[plain(50, 50, 0)]);
        let mut odd = def_groups();
        odd.overlays = osrs_js5::testutil::group(&[&overlay_file(0x2050C0, None, None), &[9, 0]], 1);
        fetch.add_cache(8, &odd, &[plain(50, 50, 0)]);
        let s = store(&dir, &fetch);
        s.versions(Some(7)).unwrap();
        let vs = s.versions(Some(8)).unwrap();
        assert!(vs.newest_refused);
        let files = map_files(&dir);
        assert!(files.contains("ref/8-2.dat"));
        s.prune(&vs, u64::MAX).unwrap();
        assert_eq!(map_files(&dir), files);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A previous version refused (its definitions don't decode) can draw nothing: the
    /// prune drops it from version.txt first (so it isn't built, fetched and refused again
    /// each run), then deletes its files with the rest no version needs.
    #[test]
    fn the_prune_with_a_refused_previous_version_still_deletes_unneeded_files() {
        let dir = tmp_dir("prune-refused-previous");
        let fetch = Arc::new(FakeFetch::new());
        let mut odd = def_groups();
        odd.overlays = osrs_js5::testutil::group(&[&overlay_file(0x2050C0, None, None), &[9, 0]], 1);
        let other = fake_region(50, 50, &[(0, 3, 3, Tile { underlay: Some(1), ..Tile::default() })], &[]);
        fetch.add_cache(6, &def_groups(), &[other]);
        fetch.add_cache(7, &odd, &[plain(50, 50, 0)]);
        fetch.add_cache(8, &def_groups(), &[plain(50, 50, 1)]);
        let s = store(&dir, &fetch);
        s.versions(Some(6)).unwrap();
        assert!(s.versions(Some(7)).unwrap().newest_refused, "7's tables fetched, 7 refused");
        s.versions(Some(8)).unwrap();
        osrs_sync::write_atomic(&dir.join("map/version.txt"), b"good 8\nprevious 7\n").unwrap();
        let s = store(&dir, &fetch);
        let vs = s.versions(None).unwrap();
        assert_eq!((good_id(&vs), vs.previous.is_none(), vs.previous_id), (Some(8), true, Some(7)));
        let v6 = s.version(6).unwrap();
        let six: BTreeSet<String> = ["ref/6-2.dat", "ref/6-5.dat", "ref/6-8.dat", "ref/6-9.dat"].map(String::from).into_iter().chain([region_file(&v6, 50, 50)]).collect();
        let before = map_files(&dir);
        assert!(six.is_subset(&before) && before.contains("ref/7-2.dat"));
        s.prune(&vs, u64::MAX).unwrap();
        let after = map_files(&dir);
        assert!(six.is_disjoint(&after), "6's files gone: {after:?}");
        assert!(!after.iter().any(|f| f.starts_with("ref/7-")), "7's tables gone: {after:?}");
        assert_eq!(version_file(&dir), "good 8\n");
        let again = store(&dir, &fetch);
        let before = fetch.requests();
        let vs = again.versions(None).unwrap();
        assert_eq!((good_id(&vs), vs.previous_id), (Some(8), None));
        assert!(matches!(again.find_region(&vs, 50, 50).unwrap(), Found::Here { older: false, .. }));
        assert_eq!(fetch.requests(), before, "nothing fetched again");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A whole-map download finished while the newest version is refused this run: it is
    /// recorded, but nothing is deleted, so the refused version's files (fetched to try
    /// it) wait for its next try; once it is no longer refused, the prune cleans up.
    #[test]
    fn drop_old_keeps_a_refused_newest_versions_files() {
        let dir = tmp_dir("drop-old-refused-newest");
        let (s, fetch, _, _) = seven_then_eight_all_read(&dir);
        let mut odd = def_groups();
        odd.overlays = osrs_js5::testutil::group(&[&overlay_file(0x2050C0, None, None), &[9, 0]], 1);
        fetch.add_cache(9, &odd, &[plain(50, 50, 0), plain(51, 50, 1)]);
        let vs = s.versions(Some(9)).unwrap();
        assert!(vs.newest_refused && good_id(&vs) == Some(8));
        assert!(download_all(&s, &vs).is_empty());
        let before = map_files(&dir);
        assert!(before.contains("ref/9-2.dat") && before.contains("ref/7-2.dat"));
        assert!(s.drop_old(&vs, &BTreeSet::new()).unwrap());
        assert_eq!(map_files(&dir), before, "nothing deleted");
        assert_eq!(s.whole().map(|w| w.cache_id), Some(8), "recorded");
        // A later run in which 9 is no longer the newest tried (none known): the prune
        // finishes the clean-up.
        let again = store(&dir, &fetch);
        let vs = again.versions(None).unwrap();
        assert!(!vs.newest_refused);
        again.prune(&vs, u64::MAX).unwrap();
        let after = map_files(&dir);
        assert!(!after.iter().any(|f| f.starts_with("ref/7-") || f.starts_with("ref/9-")), "{after:?}");
        assert_eq!(version_file(&dir), "good 8\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The newest version refused after the download's versions were taken (they say
    /// nothing of it): the store's own refusals keep `drop_old` from deleting its files.
    #[test]
    fn drop_old_keeps_files_of_a_newest_version_refused_after_the_plan() {
        let dir = tmp_dir("drop-old-refused-later");
        let (s, fetch, vs, _) = seven_then_eight_all_read(&dir);
        assert!(download_all(&s, &vs).is_empty());
        let mut odd = def_groups();
        odd.overlays = osrs_js5::testutil::group(&[&overlay_file(0x2050C0, None, None), &[9, 0]], 1);
        fetch.add_cache(9, &odd, &[plain(50, 50, 0), plain(51, 50, 1)]);
        assert!(s.versions(Some(9)).unwrap().newest_refused);
        assert!(!vs.newest_refused, "taken before");
        let before = map_files(&dir);
        assert!(before.contains("ref/9-2.dat"));
        assert!(s.drop_old(&vs, &BTreeSet::new()).unwrap());
        assert_eq!(map_files(&dir), before, "nothing deleted");
        assert_eq!(s.whole().map(|w| w.cache_id), Some(8), "recorded");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Counts the requests of a real [`OpenRs2Fetch`].
    struct Counting(OpenRs2Fetch, std::sync::atomic::AtomicUsize);

    impl Fetch for Counting {
        fn reference_table(&self, cache: u32, index: u32) -> Result<Vec<u8>, Js5Error> {
            self.1.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.0.reference_table(cache, index)
        }
        fn group(&self, cache: u32, index: u32, g: &GroupInfo) -> Result<Vec<u8>, Js5Error> {
            self.1.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.0.group(cache, index, g)
        }
    }

    /// The newest cache on OpenRS2, in a temporary folder: built, region 50_50 found;
    /// then a second Store on the folder finds it with no request. Nothing is written
    /// outside the temporary folder.
    #[test]
    #[ignore = "downloads from archive.openrs2.org"]
    fn live_store_builds_and_finds_50_50() {
        let dir = tmp_dir("live");
        let newest = OpenRs2::new().caches_json().ok().and_then(|j| osrs_js5::latest_cache_id(&j).ok()).unwrap_or(2807);
        let counting = || Arc::new(Counting(OpenRs2Fetch::new(), Default::default()));
        let first = counting();
        let s = Store::new(&dir, first.clone());
        let vs = s.versions(Some(newest)).unwrap();
        let Found::Here { version, region, older: false } = s.find_region(&vs, 50, 50).unwrap() else { panic!("50_50 not here") };
        let mut bytes = 0;
        for sub in ["ref", "groups"] {
            for e in std::fs::read_dir(dir.join("map").join(sub)).unwrap() {
                bytes += e.unwrap().metadata().unwrap().len();
            }
        }
        eprintln!(
            "cache {} (newest {newest}): region 50_50 with {} locs; {bytes} bytes stored; {} requests",
            version.cache_id,
            region.locs.len(),
            first.1.load(std::sync::atomic::Ordering::SeqCst)
        );
        let second = counting();
        let s = Store::new(&dir, second.clone());
        let vs = s.versions(Some(newest)).unwrap();
        assert!(matches!(s.find_region(&vs, 50, 50).unwrap(), Found::Here { older: false, .. }));
        let again = second.1.load(std::sync::atomic::Ordering::SeqCst);
        eprintln!("second Store: {again} requests");
        assert_eq!(again, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The newest cache's whole map from OpenRS2, in a temporary folder, as the app's
    /// "Download the whole map" gets it: one region at a time, each through the checksum
    /// URL, then the old versions dropped. Then a second Store on the folder goes through
    /// it again (the regions refused, recorded in whole.txt, skipped as the app skips them)
    /// with no request. Nothing is written outside the temporary folder. Not named `live_`,
    /// so the weekly live run (and any `live_` filter) leaves it out: run it by its name.
    #[test]
    #[ignore = "downloads the whole map (about 3,000 requests) from archive.openrs2.org"]
    fn whole_map_download_by_hand() {
        use std::sync::atomic::Ordering::SeqCst;
        let dir = tmp_dir("live-whole");
        let newest = OpenRs2::new().caches_json().ok().and_then(|j| osrs_js5::latest_cache_id(&j).ok()).unwrap_or(2807);
        let counting = || Arc::new(Counting(OpenRs2Fetch::new(), Default::default()));
        let first = counting();
        let s = Store::new(&dir, first.clone());
        let started = std::time::Instant::now();
        let vs = s.versions(Some(newest)).unwrap();
        let regions = vs.good.as_ref().unwrap().regions();
        let refused = download_all(&s, &vs);
        let took = started.elapsed();
        assert!(s.drop_old(&vs, &refused).unwrap());
        let (mut bytes, mut files) = (0, 0);
        for sub in ["ref", "groups"] {
            for e in std::fs::read_dir(dir.join("map").join(sub)).unwrap() {
                bytes += e.unwrap().metadata().unwrap().len();
                files += 1;
            }
        }
        eprintln!(
            "cache {} (newest {newest}): {} regions ({} refused: {refused:?}); {files} files, {bytes} bytes stored; {} requests in {:.1} s",
            vs.good.as_ref().unwrap().cache_id,
            regions.len(),
            refused.len(),
            first.1.load(SeqCst),
            took.as_secs_f64()
        );
        let second = counting();
        let s = Store::new(&dir, second.clone());
        let started = std::time::Instant::now();
        let vs = s.versions(Some(newest)).unwrap();
        let whole = s.whole().unwrap();
        assert_eq!(whole, Whole { cache_id: vs.good.as_ref().unwrap().cache_id, refused: refused.clone() });
        for (rx, ry) in vs.good.as_ref().unwrap().regions().into_iter().filter(|r| !whole.refused.contains(r)) {
            assert!(matches!(s.find_region(&vs, rx, ry), Ok(Found::Here { .. })), "{rx}_{ry}");
        }
        let again = second.1.load(SeqCst);
        eprintln!("second Store: {again} requests in {:.1} s", started.elapsed().as_secs_f64());
        assert_eq!(again, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
