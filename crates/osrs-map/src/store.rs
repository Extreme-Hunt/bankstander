//! Map data on disk, and the game cache versions it is drawn from.
//!
//! Under `<cache>/map/`: `ref/<cache_id>-<index>.dat`, the reference tables of indexes 2,
//! 5, 8 and 9 as served; `groups/<index>-<group>-<crc:08x>.dat`, groups as served (the
//! definitions' and the regions'), checked against their CRC before they are written and
//! after they are read, so a new game cache fetches only the groups whose CRC changed;
//! `version.txt`, `good <id>` and maybe `previous <id>`. A file is written only once it
//! decodes; a cached file that doesn't (its CRC, its container, its shape) is deleted and
//! fetched once again. Every write is atomic ([`osrs_sync::write_atomic`]); a file read
//! is dated afresh once a day old, and [`prune`] keeps the newest [`CACHE_CAP`] bytes.
//!
//! A newer game cache is adopted once its reference tables and shared definitions
//! decode and no region on disk that is drawn now (with none, region 50_50, as a probe)
//! would stop being drawn: each decodes in it, or in the good version, which becomes the
//! previous one. Until then the last good version is drawn. A region refused in the good
//! version is drawn from the previous one, if it decodes there.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use osrs_js5::{check_crc, decode_container, djb2, GroupInfo, Js5Error, OpenRs2, RefTable};

use crate::{decode_defs, decode_region, refused, region_id, DefGroups, Defs, MapError, Region};

/// The map's files on disk are pruned to this many bytes, newest kept.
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
}

impl Version {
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

/// A region looked for.
#[derive(Debug)]
pub enum Found {
    /// From `version`; `older` when the good version refuses it and it comes from the
    /// previous one.
    Here { version: Arc<Version>, region: Region, older: bool },
    /// Not in the good version's index 5 (open sea): nothing to draw.
    Absent,
}

/// The map's data on disk, fetched with a [`Fetch`] when missing.
pub struct Store {
    /// `<cache>/map`.
    dir: PathBuf,
    fetch: Arc<dyn Fetch>,
    /// Versions built this run, by cache id (the good and previous ones).
    built: Mutex<HashMap<u32, Arc<Version>>>,
    /// Cache ids refused this run: not built again until the next.
    refused: Mutex<HashSet<u32>>,
}

impl Store {
    pub fn new(cache_dir: &Path, fetch: Arc<dyn Fetch>) -> Store {
        Store { dir: cache_dir.join("map"), fetch, built: Mutex::default(), refused: Mutex::default() }
    }

    /// The versions to draw from: the good and previous ones of `version.txt`, and
    /// `newest` (the newest cache id known) built and adopted if it is newer than the good
    /// one and all it needs decodes (see [`Store::adopt`]). A refused newest keeps the old
    /// ones, with `newest_refused`; a newest that can't be fetched keeps them without.
    /// With no good version left, the error why. Adopting may fetch every region on disk
    /// whose CRC changed: call it off the UI thread, under the fetch backoff.
    pub fn versions(&self, newest: Option<u32>) -> Result<Versions, MapError> {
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
    /// so the caller remembers refusals for the run.
    pub fn find_region(&self, vs: &Versions, rx: u8, ry: u8) -> Result<Found, MapError> {
        let good = vs.good.as_ref().ok_or_else(|| MapError::Offline("no map version yet".into()))?;
        let refusal = match self.region_in(good, rx, ry) {
            Ok(Some(region)) => return Ok(Found::Here { version: good.clone(), region, older: false }),
            Ok(None) => return Ok(Found::Absent),
            Err(e @ MapError::Offline(_)) => return Err(e),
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
        let group = |index, t: &RefTable, group| -> Result<(GroupInfo, Vec<u8>), MapError> {
            let info = t.group(group).ok_or_else(|| refused(format!("cache {id} index {index} has no group {group}")))?;
            Ok((info.clone(), self.group(id, index, info, |data| Ok(data.to_vec()))?))
        };
        let (_, underlays) = group(CONFIG, &config, UNDERLAYS)?;
        let (_, overlays) = group(CONFIG, &config, OVERLAYS)?;
        let (_, locs) = group(CONFIG, &config, LOCS)?;
        let (texture_info, texture_bytes) = group(TEXTURES, &textures, 0)?;
        let scene_group = sprites.find(djb2("mapscene")).ok_or_else(|| refused(format!("cache {id} has no \"mapscene\" sprites")))?;
        let (_, scenes) = group(SPRITES, &sprites, scene_group)?;
        let g = DefGroups { config: &config, underlays: &underlays, overlays: &overlays, locs: &locs, textures: (&texture_info, &texture_bytes), scenes: &scenes };
        Ok(Version { cache_id: id, defs: Arc::new(decode_defs(&g)?), regions })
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

    /// Index `index`'s reference table of cache `id`.
    fn reference_table(&self, id: u32, index: u32) -> Result<RefTable, MapError> {
        let path = self.dir.join("ref").join(format!("{id}-{index}.dat"));
        self.cached(&path, None, || self.fetch.reference_table(id, index), |b| Ok(RefTable::parse(b)?))
    }

    /// Group `info` of index `index` (of cache `id`), decompressed and read with `decode`.
    fn group<T>(&self, id: u32, index: u32, info: &GroupInfo, decode: impl Fn(&[u8]) -> Result<T, MapError>) -> Result<T, MapError> {
        let path = self.dir.join("groups").join(format!("{index}-{}-{:08x}.dat", info.id, info.crc));
        self.cached(&path, Some(info), || self.fetch.group(id, index, info), decode)
    }

    /// The container at `path` (checked against `info`'s CRC, when it has one),
    /// decompressed and read with `decode`; a cached one that fails is deleted and
    /// fetched once again. A fetched one is written once it decodes.
    fn cached<T>(
        &self,
        path: &Path,
        info: Option<&GroupInfo>,
        fetch: impl FnOnce() -> Result<Vec<u8>, Js5Error>,
        decode: impl Fn(&[u8]) -> Result<T, MapError>,
    ) -> Result<T, MapError> {
        let open = |raw: &[u8]| -> Result<T, MapError> {
            if let Some(g) = info {
                check_crc(raw, g.crc, g.id)?;
            }
            decode(&decode_container(raw)?)
        };
        if let Ok(raw) = std::fs::read(path) {
            match open(&raw) {
                Ok(t) => {
                    touch(path, SystemTime::now());
                    return Ok(t);
                }
                Err(e) => {
                    log::warn!("map: {}: {e}; fetching it again", path.display());
                    if let Err(e) = std::fs::remove_file(path) {
                        log::warn!("map: deleting {}: {e}", path.display());
                    }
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

/// Deletes the oldest map files (`<cache>/map/ref/` and `groups/` together), by
/// modification time, until those left take at most `cap` bytes, and half-written files
/// older than a day. Other files are left alone.
pub fn prune(cache_dir: &Path, cap: u64) -> std::io::Result<()> {
    let now = SystemTime::now();
    let mut files = Vec::new();
    for sub in ["ref", "groups"] {
        let entries = match std::fs::read_dir(cache_dir.join("map").join(sub)) {
            Ok(e) => e,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            let Ok(meta) = entry.metadata() else { continue };
            if !meta.is_file() {
                continue;
            }
            let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            if name.ends_with(".dat") {
                files.push((modified, meta.len(), entry.path()));
            } else if name.ends_with(osrs_sync::TMP_SUFFIX) && now.duration_since(modified).is_ok_and(|age| age > TOUCH_AFTER) {
                // Left over by a write that never finished (one going on is younger).
                if let Err(e) = std::fs::remove_file(entry.path()) {
                    log::warn!("pruning {}: {e}", entry.path().display());
                }
            }
        }
    }
    // Newest first; ties by name, so the same files are kept every time.
    files.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.2.cmp(&b.2)));
    let mut kept = 0u64;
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

    #[test]
    fn prune_keeps_newest_under_cap() {
        let dir = tmp_dir("prune");
        assert!(prune(&dir, 10).is_ok(), "no folder yet is nothing to prune");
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
        prune(&dir, 1000).unwrap();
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
}
