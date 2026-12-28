//! Map pictures for the Highlights map: mejrs/layers_osrs's map squares at zoom 2, one
//! 256×256 picture per region (64×64 tiles) and floor, fetched while a map is shown and
//! cached on disk as `<cache>/map-tiles/2/<floor>_<rx>_<ry>.png`.
//!
//! That repository has no licence: its pictures are only fetched at runtime and cached on
//! this machine, never bundled or committed (the tests make their own tiny PNGs).
//!
//! As item icons (see `icons`): decoded on [`WORKERS`] background threads, those asked
//! for in the newest frame first; a tile no frame asked for in the last
//! [`STALE_FRAMES`] frames is dropped before it is uploaded; "no picture there" (a 404)
//! is remembered (`.none`) and asked again after a week; any other failure is
//! [`TileState::Offline`], tried again after [`RETRY_AFTER`] and never remembered; after
//! such a failure no tile is fetched until [`RETRY_AFTER`] has passed, then one, and a
//! success lets the rest go (see [`Backoff`]). About [`MAX_TEXTURES`] textures are kept,
//! the least recently drawn let go first, but never one drawn this frame or the last (a
//! map showing more has them all). The cache is pruned to [`CACHE_CAP`] by modification
//! time once a run, off the UI thread.
//! Nothing starts (no thread, no request, no prune) until a tile is first asked for.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use eframe::egui;
use osrs_items::IconError;

use crate::icons::{decode_sized, load_or_fetch_at, Cached, Done, Pool, RETRY_AFTER, STALE_FRAMES};

/// Decoding threads.
const WORKERS: usize = 2;
/// The map textures kept (24 × 256 KB), more only while more are drawn.
const MAX_TEXTURES: usize = 24;
/// A map picture's side, in pixels: anything else is refused from its header.
const SIDE: u32 = 256;
/// The map pictures cache is pruned to this many bytes, newest kept.
pub(crate) const CACHE_CAP: u64 = 40 << 20;
/// A cached picture drawn again is dated afresh (for the prune) once it is this old; a
/// half-written file (`.osrs-tmp`) this old is left over and pruned.
const TOUCH_AFTER: Duration = Duration::from_secs(24 * 60 * 60);

/// One map picture: region (`rx`, `ry`) on `floor` (0 to 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TileKey {
    pub floor: u8,
    pub rx: u8,
    pub ry: u8,
}

/// Gets a map picture's PNG (GitHub; tests use their own and never the network).
pub(crate) type Fetch = fn(TileKey) -> Result<Vec<u8>, IconError>;

/// The real fetch: `osrs_items::fetch_map_tile`.
pub(crate) fn fetch_github(k: TileKey) -> Result<Vec<u8>, IconError> {
    osrs_items::fetch_map_tile(k.floor, k.rx, k.ry)
}

/// The fetch of an app built without the network (every test's): a picture not cached
/// fails as if offline.
pub(crate) fn no_network(_: TileKey) -> Result<Vec<u8>, IconError> {
    Err(IconError::Failed("no network".into()))
}

/// What the map can draw for a tile.
#[derive(Clone)]
pub enum TileState {
    #[cfg_attr(not(test), allow(dead_code))] // the map (Task 4.5) draws it
    Ready(egui::TextureHandle),
    /// Being read, fetched or decoded.
    Loading,
    /// There is no picture of this region and floor (asked again after a week).
    NoPicture,
    /// It couldn't be fetched (offline, a timeout, a server error, a bad picture); asked
    /// again after a while, and meanwhile still offline.
    Offline,
}

impl std::fmt::Debug for TileState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            TileState::Ready(_) => "Ready",
            TileState::Loading => "Loading",
            TileState::NoPicture => "NoPicture",
            TileState::Offline => "Offline",
        })
    }
}

/// Decodes a map picture (the tests swap it).
type Decode = fn(&[u8]) -> Result<egui::ColorImage, String>;

/// Why a worker gave no picture.
#[derive(Debug)]
enum Fail {
    /// No picture there (a 404, or remembered).
    NotFound,
    /// Not fetched: the network failed, or the [`Backoff`] held it back. With the
    /// backoff's [`Backoff::recoveries`] then: one that has moved on since was offline
    /// in a spell that is over.
    Offline(u64),
    /// Fetched but unusable (not a 256×256 PNG), or its job panicked; logged.
    Bad(String),
}

/// The workers and what they send back, once started.
struct Running {
    pool: Pool<TileKey>,
    done: Receiver<(TileKey, Done<Result<egui::ColorImage, Fail>>)>,
}

/// Shared by the workers, so that offline the app doesn't keep asking: after a fetch
/// fails (other than a 404), no tile is fetched until [`RETRY_AFTER`] has passed since,
/// then one at a time; one that reaches the server ends the spell.
#[derive(Default)]
struct Backoff {
    spell: Mutex<Spell>,
    /// Offline spells that have ended.
    recoveries: AtomicU64,
}

#[derive(Default)]
struct Spell {
    /// The last failure of the spell going on.
    failed_at: Option<Instant>,
    /// A fetch is trying whether the spell is over.
    probing: bool,
}

impl Backoff {
    /// Whether a fetch may go out at `now`: always outside a spell; in one, a single
    /// fetch once [`RETRY_AFTER`] has passed since its last failure.
    fn begin(&self, now: Instant) -> bool {
        let Ok(mut s) = self.spell.lock() else { return true };
        match s.failed_at {
            None => true,
            Some(at) if !s.probing && now.saturating_duration_since(at) >= RETRY_AFTER => {
                s.probing = true;
                true
            }
            Some(_) => false,
        }
    }

    /// A fetch [`Backoff::begin`] let out ended: it `reached` the server (a picture or a
    /// 404) or not. True when this failure starts a spell: the one to log.
    fn end(&self, reached: bool, now: Instant) -> bool {
        let Ok(mut s) = self.spell.lock() else { return false };
        s.probing = false;
        if reached {
            if s.failed_at.take().is_some() {
                self.recoveries.fetch_add(1, Ordering::SeqCst);
            }
            false
        } else {
            s.failed_at.replace(now).is_none()
        }
    }

    fn recoveries(&self) -> u64 {
        self.recoveries.load(Ordering::SeqCst)
    }

    /// `fetch(k)` if the spell lets it go out (else offline without asking); a failure
    /// that starts a spell is logged.
    fn fetch(&self, k: TileKey, fetch: Fetch) -> Result<Vec<u8>, IconError> {
        if !self.begin(Instant::now()) {
            return Err(IconError::Failed("offline: waiting before asking again".into()));
        }
        let r = match std::panic::catch_unwind(|| fetch(k)) {
            Ok(r) => r,
            Err(p) => {
                self.end(false, Instant::now());
                std::panic::resume_unwind(p)
            }
        };
        if let Err(IconError::Failed(e)) = &r {
            if self.end(false, Instant::now()) {
                log::warn!("map pictures can't be fetched (asking again in {} s): {e}", RETRY_AFTER.as_secs());
            }
        } else if self.end(true, Instant::now()) {
            log::info!("map pictures can be fetched again");
        }
        r
    }
}

pub struct MapTiles {
    /// The app's cache folder (pictures in `<dir>/map-tiles/2`).
    dir: PathBuf,
    fetch: Fetch,
    decode: Decode,
    workers: usize,
    /// Started at the first [`MapTiles::get`].
    running: Option<Running>,
    /// The frame tiles were last asked in.
    frame: u64,
    /// Uploaded pictures, with the last frame each was asked for.
    textures: HashMap<TileKey, (egui::TextureHandle, u64)>,
    /// Queued or loading, with the last frame each was asked for.
    pending: HashMap<TileKey, u64>,
    /// No picture there (a 404, or remembered): not asked again this run.
    none: HashSet<TileKey>,
    /// When each tile last failed (offline): asked again after [`RETRY_AFTER`].
    offline: HashMap<TileKey, Instant>,
    backoff: Arc<Backoff>,
    /// The backoff's spells ended, as last seen: one more, and the offline tiles are
    /// asked for again at once.
    recoveries: u64,
}

impl MapTiles {
    /// Map pictures cached under `cache_dir/map-tiles/2`, a picture not cached got with
    /// `fetch` (the app: [`fetch_github`]). Starts nothing: the workers start, and the
    /// cache is pruned, at the first [`MapTiles::get`].
    pub fn new(cache_dir: &Path, fetch: Fetch) -> MapTiles {
        MapTiles::with(cache_dir, fetch, WORKERS, decode_tile)
    }

    fn with(cache_dir: &Path, fetch: Fetch, workers: usize, decode: Decode) -> MapTiles {
        MapTiles {
            dir: cache_dir.to_path_buf(),
            fetch,
            decode,
            workers,
            running: None,
            frame: 0,
            textures: HashMap::new(),
            pending: HashMap::new(),
            none: HashSet::new(),
            offline: HashMap::new(),
            backoff: Arc::default(),
            recoveries: 0,
        }
    }

    /// What there is to draw for `key` this frame. Never blocks: a tile not loaded is
    /// queued (read from the cache, else fetched) and is [`TileState::Loading`]
    /// meanwhile, or still [`TileState::Offline`] while one that failed is tried again.
    #[cfg_attr(not(test), allow(dead_code))] // the map (Task 4.5) draws from it
    pub fn get(&mut self, ctx: &egui::Context, key: TileKey) -> TileState {
        self.collect(ctx);
        let frame = self.frame;
        if let Some((tex, used)) = self.textures.get_mut(&key) {
            *used = frame;
            return TileState::Ready(tex.clone());
        }
        if let Some(wanted) = self.pending.get_mut(&key) {
            *wanted = frame;
            if let Some(r) = &self.running {
                r.pool.want(key, true, frame);
            }
            return self.waiting_state(key);
        }
        if self.none.contains(&key) {
            return TileState::NoPicture;
        }
        if self.offline.get(&key).is_some_and(|at| at.elapsed() < RETRY_AFTER) {
            return TileState::Offline;
        }
        self.start().pool.ask(ctx, key, true, frame);
        self.pending.insert(key, frame);
        self.waiting_state(key)
    }

    /// A queued tile's state: still offline while one that failed is tried again.
    fn waiting_state(&self, key: TileKey) -> TileState {
        if self.offline.contains_key(&key) {
            TileState::Offline
        } else {
            TileState::Loading
        }
    }

    /// Whether tiles are still loading (the map asks for a repaint meanwhile).
    #[cfg_attr(not(test), allow(dead_code))] // the map (Task 4.5) asks
    pub fn busy(&self) -> bool {
        !self.pending.is_empty()
    }

    /// The workers, started (and the cache pruned, on a thread of its own) if they
    /// weren't.
    fn start(&mut self) -> &Running {
        self.running.get_or_insert_with(|| {
            let cache = self.dir.clone();
            std::thread::spawn(move || {
                if let Err(e) = prune(&cache, CACHE_CAP) {
                    log::warn!("pruning the map pictures: {e}");
                }
            });
            let (tx, done) = channel();
            let (dir, fetch, decode, backoff) = (self.dir.clone(), self.fetch, self.decode, Arc::clone(&self.backoff));
            let pool = Pool::start(self.workers, tx, move |key, _| {
                let epoch = backoff.recoveries();
                let mut offline = false;
                let fetched = |k| {
                    let r = backoff.fetch(k, fetch);
                    offline = matches!(r, Err(IconError::Failed(_)));
                    r
                };
                load_tile(&dir, key, fetched, decode, SystemTime::now()).map_err(|e| match e {
                    IconError::NotFound => Fail::NotFound,
                    IconError::Failed(_) if offline => Fail::Offline(epoch),
                    IconError::Failed(e) => Fail::Bad(e),
                })
            });
            Running { pool, done }
        })
    }

    fn collect(&mut self, ctx: &egui::Context) {
        let Some(running) = &self.running else { return };
        let frame = ctx.cumulative_frame_nr();
        if frame != self.frame {
            self.frame = frame;
            running.pool.now(frame);
        }
        let recoveries = self.backoff.recoveries();
        if recoveries != self.recoveries {
            // Back online: the tiles that failed are asked for again at once.
            self.recoveries = recoveries;
            self.offline.clear();
        }
        while let Ok((key, done)) = running.done.try_recv() {
            let wanted = self.pending.remove(&key).unwrap_or(0);
            let result = match done {
                Done::Ran(r) => r,
                Done::Dropped => continue,
                Done::Panicked(e) => Err(Fail::Bad(e)),
            };
            match result {
                // No frame asked for it lately (the map moved on): not uploaded.
                Ok(_) if frame.saturating_sub(wanted) > STALE_FRAMES => {}
                Ok(img) => {
                    self.offline.remove(&key);
                    let name = format!("map-{}-{}-{}", key.floor, key.rx, key.ry);
                    self.textures.insert(key, (ctx.load_texture(name, img, egui::TextureOptions::LINEAR), frame));
                }
                Err(Fail::NotFound) => {
                    self.offline.remove(&key);
                    self.none.insert(key);
                }
                // Offline in a spell that ended meanwhile: asked for again at the next get.
                Err(Fail::Offline(epoch)) if epoch != recoveries => {}
                Err(Fail::Offline(_)) => {
                    self.offline.insert(key, Instant::now());
                }
                Err(Fail::Bad(e)) => {
                    log::warn!("map picture {}: {e}", file_stem(key));
                    self.offline.insert(key, Instant::now());
                }
            }
        }
        self.evict();
    }

    /// Lets go of the least recently drawn textures over [`MAX_TEXTURES`], but never one
    /// drawn this frame or the last (a frame asks for its tiles one by one, so those not
    /// asked yet this frame were drawn the last): a map showing more keeps them all, and
    /// the count comes back down once it shows fewer.
    fn evict(&mut self) {
        let frame = self.frame;
        while self.textures.len() > MAX_TEXTURES {
            let oldest = self.textures.iter().filter(|(_, (_, used))| used.saturating_add(1) < frame).min_by_key(|(_, (_, used))| *used).map(|(k, _)| *k);
            let Some(oldest) = oldest else { break };
            self.textures.remove(&oldest);
        }
    }
}

/// `<floor>_<rx>_<ry>`, as the source names a picture.
fn file_stem(k: TileKey) -> String {
    format!("{}_{}_{}", k.floor, k.rx, k.ry)
}

/// Where the map pictures are cached: `<cache>/map-tiles/2`.
pub(crate) fn tiles_dir(cache_dir: &Path) -> PathBuf {
    cache_dir.join("map-tiles").join("2")
}

/// Where a map picture is cached: `<cache>/map-tiles/2/<floor>_<rx>_<ry>.png`.
pub(crate) fn tile_path(cache_dir: &Path, k: TileKey) -> PathBuf {
    tiles_dir(cache_dir).join(format!("{}.png", file_stem(k)))
}

/// The mark that there is no picture of `k`: `<floor>_<rx>_<ry>.none` beside it.
fn none_path(cache_dir: &Path, k: TileKey) -> PathBuf {
    tiles_dir(cache_dir).join(format!("{}.none", file_stem(k)))
}

/// A map picture, decoded with `decode`: from the cache, or fetched with `fetch` and
/// cached (see `icons::load_or_fetch_at`: only a picture `decode` takes is cached; a 404
/// is remembered for a week; any other failure is not remembered). A cached picture used
/// again is dated afresh once a day old, so the prune keeps what is looked at.
fn load_tile(
    cache_dir: &Path,
    k: TileKey,
    fetch: impl FnOnce(TileKey) -> Result<Vec<u8>, IconError>,
    decode: Decode,
    now: SystemTime,
) -> Result<egui::ColorImage, IconError> {
    let png = tile_path(cache_dir, k);
    let what = format!("map picture {}", file_stem(k));
    let at = Cached { png: &png, none: &none_path(cache_dir, k), what: &what, source: "GitHub" };
    let img = load_or_fetch_at(&at, || fetch(k), decode, now)?;
    touch(&png, now);
    Ok(img)
}

/// Dates `path` `now` if it is older than [`TOUCH_AFTER`]; a failure only costs the prune
/// its order.
fn touch(path: &Path, now: SystemTime) {
    let old = std::fs::metadata(path).and_then(|m| m.modified()).is_ok_and(|at| now.duration_since(at).is_ok_and(|age| age > TOUCH_AFTER));
    if old {
        let _ = std::fs::File::options().write(true).open(path).and_then(|f| f.set_modified(now));
    }
}

/// A map picture's PNG as an image: only 256×256, refused from its header otherwise.
fn decode_tile(png: &[u8]) -> Result<egui::ColorImage, String> {
    decode_sized(png, |w, h| match (w, h) {
        (SIDE, SIDE) => Ok(()),
        _ => Err(format!("{w}×{h} is not a map picture ({SIDE}×{SIDE})")),
    })
}

/// Deletes the oldest cached map pictures (and no-picture marks), by modification time,
/// until those left take at most `cap` bytes, and half-written files (`.osrs-tmp`) older
/// than a day. Other files in the folder are left alone.
pub(crate) fn prune(cache_dir: &Path, cap: u64) -> std::io::Result<()> {
    let dir = tiles_dir(cache_dir);
    let entries = match std::fs::read_dir(&dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let now = SystemTime::now();
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Ok(meta) = entry.metadata() else { continue };
        if !meta.is_file() {
            continue;
        }
        let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        if name.ends_with(".png") || name.ends_with(".none") {
            files.push((modified, meta.len(), entry.path()));
        } else if name.ends_with(osrs_sync::TMP_SUFFIX) && now.duration_since(modified).is_ok_and(|age| age > TOUCH_AFTER) {
            // Left over by a write that never finished (one going on is younger).
            if let Err(e) = std::fs::remove_file(entry.path()) {
                log::warn!("pruning {}: {e}", entry.path().display());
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
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    fn tmp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("bankstander-tiles-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn png_of(w: u32, h: u32) -> Vec<u8> {
        let mut png = Vec::new();
        image::RgbaImage::from_pixel(w, h, image::Rgba([40, 90, 30, 255]))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        png
    }

    fn key(floor: u8, rx: u8, ry: u8) -> TileKey {
        TileKey { floor, rx, ry }
    }

    fn tile(_: TileKey) -> Result<Vec<u8>, IconError> {
        Ok(png_of(SIDE, SIDE))
    }

    /// A fetch that fails the test if it is called.
    fn never(k: TileKey) -> Result<Vec<u8>, IconError> {
        panic!("fetched {k:?}")
    }

    /// Collects results until no tile is loading (failing after 10 s).
    fn settle(tiles: &mut MapTiles, ctx: &egui::Context) {
        crate::test_support::wait_until("map tiles still loading", || {
            tiles.collect(ctx);
            !tiles.busy()
        });
    }

    fn next_frame(ctx: &egui::Context) {
        let _ = crate::test_support::run_ui(ctx, Default::default(), |_| {});
    }

    fn ready(s: &TileState) -> bool {
        matches!(s, TileState::Ready(_))
    }

    #[test]
    fn cached_png_loads_without_fetch() {
        let dir = tmp_dir("cached");
        let k = key(0, 50, 50);
        osrs_sync::write_atomic(&tile_path(&dir, k), &png_of(SIDE, SIDE)).unwrap();
        assert_eq!(tile_path(&dir, k), dir.join("map-tiles").join("2").join("0_50_50.png"));
        let mut tiles = MapTiles::new(&dir, never);
        let ctx = egui::Context::default();
        assert!(matches!(tiles.get(&ctx, k), TileState::Loading));
        assert!(tiles.busy());
        settle(&mut tiles, &ctx);
        let TileState::Ready(tex) = tiles.get(&ctx, k) else { panic!("not ready") };
        assert_eq!(tex.resolution(), [SIDE as usize, SIDE as usize]);
        assert!(tiles.offline.is_empty(), "the fetch was never called");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A fetched picture is cached (atomically: nothing else left in the folder); a 200
    /// that isn't a PNG is not, and is offline, not "no picture".
    #[test]
    fn fetched_png_cached_bad_png_not() {
        let dir = tmp_dir("fetched");
        let k = key(1, 48, 52);
        let img = load_tile(&dir, k, tile, decode_tile, SystemTime::now()).unwrap();
        assert_eq!(img.resolution(), [SIDE as usize, SIDE as usize]);
        assert_eq!(std::fs::read(tile_path(&dir, k)).unwrap(), png_of(SIDE, SIDE));
        assert_eq!(std::fs::read_dir(tiles_dir(&dir)).unwrap().count(), 1, "no temp files left");
        fn html(_: TileKey) -> Result<Vec<u8>, IconError> {
            Ok(b"<html>Rate limited</html>".to_vec())
        }
        let k2 = key(0, 48, 52);
        let r = load_tile(&dir, k2, html, decode_tile, SystemTime::now());
        assert!(matches!(&r, Err(IconError::Failed(e)) if e.contains("no PNG")), "{r:?}");
        assert!(!tile_path(&dir, k2).exists() && !none_path(&dir, k2).exists(), "neither cached nor marked");
        // In the app: offline, not "no picture".
        let mut tiles = MapTiles::new(&dir, html);
        let ctx = egui::Context::default();
        tiles.get(&ctx, k2);
        settle(&mut tiles, &ctx);
        assert!(matches!(tiles.get(&ctx, k2), TileState::Offline));
        // A bad file already cached is replaced.
        osrs_sync::write_atomic(&tile_path(&dir, k2), b"<html>").unwrap();
        assert!(load_tile(&dir, k2, tile, decode_tile, SystemTime::now()).is_ok());
        assert_eq!(std::fs::read(tile_path(&dir, k2)).unwrap(), png_of(SIDE, SIDE));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn not_found_marks_none_rechecked_after_week() {
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        fn missing(_: TileKey) -> Result<Vec<u8>, IconError> {
            CALLS.fetch_add(1, Ordering::SeqCst);
            Err(IconError::NotFound)
        }
        let dir = tmp_dir("none");
        let k = key(3, 30, 30);
        let now = SystemTime::now();
        let day = Duration::from_secs(24 * 60 * 60);
        assert_eq!(load_tile(&dir, k, missing, decode_tile, now).unwrap_err(), IconError::NotFound);
        assert!(none_path(&dir, k).is_file(), "remembered");
        assert!(!tile_path(&dir, k).exists());
        assert!(load_tile(&dir, k, missing, decode_tile, now + 6 * day).is_err());
        assert_eq!(CALLS.load(Ordering::SeqCst), 1, "not asked again within the week");
        let img = load_tile(&dir, k, tile, decode_tile, now + 8 * day).unwrap();
        assert_eq!(img.resolution(), [SIDE as usize, SIDE as usize], "asked again a week on");
        assert!(!none_path(&dir, k).exists(), "the mark goes once there is a picture");
        // In the app: no picture, and not asked again this run.
        let k2 = key(3, 31, 30);
        let mut tiles = MapTiles::new(&dir, missing);
        let ctx = egui::Context::default();
        assert!(matches!(tiles.get(&ctx, k2), TileState::Loading));
        settle(&mut tiles, &ctx);
        assert!(matches!(tiles.get(&ctx, k2), TileState::NoPicture));
        assert!(!tiles.busy(), "not asked again");
        assert_eq!(CALLS.load(Ordering::SeqCst), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn offline_is_offline_not_nopicture() {
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        fn down(_: TileKey) -> Result<Vec<u8>, IconError> {
            CALLS.fetch_add(1, Ordering::SeqCst);
            Err(IconError::Failed("timed out".into()))
        }
        let dir = tmp_dir("offline");
        let k = key(0, 50, 50);
        let mut tiles = MapTiles::new(&dir, down);
        let ctx = egui::Context::default();
        assert!(matches!(tiles.get(&ctx, k), TileState::Loading));
        settle(&mut tiles, &ctx);
        assert!(matches!(tiles.get(&ctx, k), TileState::Offline));
        assert!(!tiles.busy(), "not asked again at once");
        assert!(!none_path(&dir, k).exists() && !tile_path(&dir, k).exists(), "never remembered as no picture");
        // Tried again after a while; still offline while it is, never "loading".
        tiles.offline.insert(k, Instant::now() - RETRY_AFTER);
        tiles.backoff.spell.lock().unwrap().failed_at = Some(Instant::now() - RETRY_AFTER);
        assert!(matches!(tiles.get(&ctx, k), TileState::Offline));
        assert!(tiles.busy(), "asked again");
        settle(&mut tiles, &ctx);
        assert!(matches!(tiles.get(&ctx, k), TileState::Offline));
        assert_eq!(CALLS.load(Ordering::SeqCst), 2);
        // Cached meanwhile: ready, read from the cache though the backoff holds fetches.
        osrs_sync::write_atomic(&tile_path(&dir, k), &png_of(SIDE, SIDE)).unwrap();
        tiles.offline.insert(k, Instant::now() - RETRY_AFTER);
        tiles.get(&ctx, k);
        settle(&mut tiles, &ctx);
        assert!(ready(&tiles.get(&ctx, k)));
        assert!(!tiles.offline.contains_key(&k));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn texture_cap_evicts_least_recent() {
        let dir = tmp_dir("cap");
        let mut tiles = MapTiles::new(&dir, tile);
        let ctx = egui::Context::default();
        let keys: Vec<TileKey> = (0..=MAX_TEXTURES as u8).map(|i| key(0, 40 + i, 50)).collect();
        for &k in &keys[..MAX_TEXTURES] {
            tiles.get(&ctx, k);
            settle(&mut tiles, &ctx);
            assert!(ready(&tiles.get(&ctx, k)));
            next_frame(&ctx);
        }
        assert_eq!(tiles.textures.len(), MAX_TEXTURES);
        // The first is drawn again, so the second is now the least recent.
        assert!(ready(&tiles.get(&ctx, keys[0])));
        tiles.get(&ctx, keys[MAX_TEXTURES]);
        settle(&mut tiles, &ctx);
        assert_eq!(tiles.textures.len(), MAX_TEXTURES);
        assert!(!tiles.textures.contains_key(&keys[1]), "the least recent let go");
        assert!(tiles.textures.contains_key(&keys[0]) && tiles.textures.contains_key(&keys[MAX_TEXTURES]));
        // Asked for again, it loads again (from the cache).
        assert!(matches!(tiles.get(&ctx, keys[1]), TileState::Loading));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A map showing more tiles than the cap gets them all, each decoded once (never let
    /// go while drawn, so never loaded again); once it shows a few, the count comes back
    /// under the cap.
    #[test]
    fn more_tiles_drawn_than_the_cap_all_ready_decoded_once() {
        static DECODES: AtomicUsize = AtomicUsize::new(0);
        fn counted(png: &[u8]) -> Result<egui::ColorImage, String> {
            DECODES.fetch_add(1, Ordering::SeqCst);
            decode_tile(png)
        }
        for n in [MAX_TEXTURES + 1, 40] {
            DECODES.store(0, Ordering::SeqCst);
            let dir = tmp_dir(&format!("soft-cap-{n}"));
            let mut tiles = MapTiles::with(&dir, tile, WORKERS, counted);
            let ctx = egui::Context::default();
            let keys: Vec<TileKey> = (0..n as u8).map(|i| key(0, i, 60)).collect();
            let mut rounds = 0;
            loop {
                // One frame of the map: every tile asked for, the results collected.
                let all = keys.iter().filter(|&&k| ready(&tiles.get(&ctx, k))).count() == n;
                if all {
                    break;
                }
                settle(&mut tiles, &ctx);
                next_frame(&ctx);
                rounds += 1;
                assert!(rounds < 20, "{n} tiles never all ready");
            }
            for _ in 0..3 {
                next_frame(&ctx);
                assert!(keys.iter().all(|&k| ready(&tiles.get(&ctx, k))), "{n}: all stay ready while drawn");
            }
            assert_eq!(DECODES.load(Ordering::SeqCst), n, "{n}: each decoded once");
            assert_eq!(tiles.textures.len(), n);
            // Now only a few are drawn.
            for _ in 0..3 {
                next_frame(&ctx);
                for &k in &keys[..3] {
                    assert!(ready(&tiles.get(&ctx, k)));
                }
            }
            assert!(tiles.textures.len() <= MAX_TEXTURES, "{n}: back under the cap, {}", tiles.textures.len());
            assert!(keys[..3].iter().all(|k| tiles.textures.contains_key(k)), "those drawn are kept");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// Offline, the workers don't keep asking: after a failure no tile is fetched for
    /// 30 s, then one; when it gets through, the rest are asked for at once. Only the
    /// first failure of each offline spell is logged.
    #[test]
    fn offline_backoff_asks_one_tile_then_resumes() {
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        static ONLINE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        const MARK: &str = "backoff-test-down";
        fn flaky(_: TileKey) -> Result<Vec<u8>, IconError> {
            CALLS.fetch_add(1, Ordering::SeqCst);
            if ONLINE.load(Ordering::SeqCst) {
                Ok(png_of(SIDE, SIDE))
            } else {
                Err(IconError::Failed(MARK.into()))
            }
        }
        crate::test_log::init();
        let logged = || crate::test_log::lines().iter().filter(|l| l.contains(MARK)).count();
        let dir = tmp_dir("backoff");
        let mut tiles = MapTiles::with(&dir, flaky, 1, decode_tile);
        let ctx = egui::Context::default();
        let keys: Vec<TileKey> = (0..5).map(|i| key(0, 70 + i, 50)).collect();
        let ask_all = |tiles: &mut MapTiles| {
            for &k in &keys {
                tiles.get(&ctx, k);
            }
            settle(tiles, &ctx);
        };
        // 30 s on, for the spell and for each tile.
        let later = |tiles: &mut MapTiles| {
            tiles.backoff.spell.lock().unwrap().failed_at = Some(Instant::now() - RETRY_AFTER);
            for at in tiles.offline.values_mut() {
                *at = Instant::now() - RETRY_AFTER;
            }
        };
        ask_all(&mut tiles);
        assert_eq!(CALLS.load(Ordering::SeqCst), 1, "one failure, the others held back");
        assert!(keys.iter().all(|&k| matches!(tiles.get(&ctx, k), TileState::Offline)));
        assert_eq!(logged(), 1);
        later(&mut tiles);
        ask_all(&mut tiles);
        assert_eq!(CALLS.load(Ordering::SeqCst), 2, "30 s on, one tile is tried");
        assert!(keys.iter().all(|&k| matches!(tiles.get(&ctx, k), TileState::Offline)));
        assert_eq!(logged(), 1, "the same spell is logged once");
        // Back online: the one tried gets through, then the rest.
        ONLINE.store(true, Ordering::SeqCst);
        later(&mut tiles);
        ask_all(&mut tiles);
        ask_all(&mut tiles);
        assert!(keys.iter().all(|&k| ready(&tiles.get(&ctx, k))), "all fetched once back online");
        assert_eq!(CALLS.load(Ordering::SeqCst), 2 + keys.len());
        // A new spell is logged again.
        ONLINE.store(false, Ordering::SeqCst);
        ask_all(&mut tiles);
        tiles.get(&ctx, key(0, 90, 50));
        settle(&mut tiles, &ctx);
        assert_eq!(logged(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn backoff_spells() {
        let b = Backoff::default();
        let t = Instant::now();
        assert!(b.begin(t));
        assert!(b.end(false, t), "the first failure starts a spell");
        assert!(!b.begin(t + Duration::from_secs(29)), "held back");
        assert!(b.begin(t + RETRY_AFTER), "one tried");
        assert!(!b.begin(t + RETRY_AFTER), "only one at a time");
        assert!(!b.end(false, t + RETRY_AFTER), "the same spell");
        assert!(!b.begin(t + RETRY_AFTER + Duration::from_secs(1)), "held back again");
        assert!(b.begin(t + 2 * RETRY_AFTER));
        assert!(!b.end(true, t + 2 * RETRY_AFTER));
        assert_eq!(b.recoveries(), 1);
        assert!(b.begin(t + 2 * RETRY_AFTER) && b.begin(t + 2 * RETRY_AFTER), "free again");
    }

    /// A cached file the decoder panics on is deleted and fetched afresh.
    #[test]
    fn cached_file_that_panics_the_decoder_is_fetched_afresh() {
        fn fragile(png: &[u8]) -> Result<egui::ColorImage, String> {
            if png.ends_with(b"POISON") {
                panic!("decoder fell over");
            }
            decode_tile(png)
        }
        let dir = tmp_dir("poison");
        let k = key(0, 50, 50);
        let mut bad = png_of(SIDE, SIDE);
        bad.extend_from_slice(b"POISON");
        osrs_sync::write_atomic(&tile_path(&dir, k), &bad).unwrap();
        let img = load_tile(&dir, k, tile, fragile, SystemTime::now()).unwrap();
        assert_eq!(img.resolution(), [256, 256]);
        assert_eq!(std::fs::read(tile_path(&dir, k)).unwrap(), png_of(SIDE, SIDE), "replaced");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// With the one worker busy, a tile no frame asked for in the last two frames is
    /// dropped: queued, it is never fetched; decoded meanwhile, it is never uploaded.
    #[test]
    fn unwanted_tile_dropped_unloaded() {
        static GATE: crate::test_support::Gate = crate::test_support::Gate::new();
        static ORDER: Mutex<Vec<TileKey>> = Mutex::new(Vec::new());
        fn gated(k: TileKey) -> Result<Vec<u8>, IconError> {
            GATE.pass();
            ORDER.lock().unwrap().push(k);
            Ok(png_of(SIDE, SIDE))
        }
        let dir = tmp_dir("stale");
        let mut tiles = MapTiles::with(&dir, gated, 1, decode_tile);
        let ctx = egui::Context::default();
        let (a, b) = (key(0, 50, 50), key(0, 51, 50));
        tiles.get(&ctx, a); // the worker takes it and waits at the gate
        crate::test_support::wait_until("the worker takes a", || !tiles.running.as_ref().unwrap().pool.queued(a));
        tiles.get(&ctx, b);
        for _ in 0..=STALE_FRAMES {
            next_frame(&ctx);
        }
        tiles.collect(&ctx);
        GATE.open();
        settle(&mut tiles, &ctx);
        assert_eq!(*ORDER.lock().unwrap(), [a], "b was dropped unfetched");
        assert!(tiles.textures.is_empty(), "a was decoded but not uploaded");
        assert!(tiles.offline.is_empty() && tiles.none.is_empty(), "dropped is neither offline nor no picture");
        // Asked for again, a loads (from the cache) and b is fetched.
        tiles.get(&ctx, a);
        tiles.get(&ctx, b);
        settle(&mut tiles, &ctx);
        assert!(ready(&tiles.get(&ctx, a)) && ready(&tiles.get(&ctx, b)));
        assert_eq!(*ORDER.lock().unwrap(), [a, b]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `png` with its header (IHDR) saying `w`×`h`, its checksum made right.
    fn claims_size(png: &[u8], w: u32, h: u32) -> Vec<u8> {
        fn crc32(bytes: &[u8]) -> u32 {
            let mut c = !0u32;
            for &b in bytes {
                c ^= u32::from(b);
                for _ in 0..8 {
                    c = if c & 1 == 1 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
                }
            }
            !c
        }
        let mut out = png.to_vec();
        // The signature (8), the IHDR chunk's length (4) and type (4), then its data (13).
        assert_eq!(&out[12..16], b"IHDR");
        out[16..20].copy_from_slice(&w.to_be_bytes());
        out[20..24].copy_from_slice(&h.to_be_bytes());
        let crc = crc32(&out[12..29]);
        out[29..33].copy_from_slice(&crc.to_be_bytes());
        out
    }

    #[test]
    fn non_256_image_refused_from_header() {
        assert_eq!(decode_tile(&png_of(SIDE, SIDE)).unwrap().resolution(), [256, 256]);
        for (w, h) in [(512, 512), (256, 255), (1, 256), (128, 128)] {
            let e = decode_tile(&png_of(w, h)).unwrap_err();
            assert!(e.contains("not a map picture"), "{w}×{h}: {e}");
        }
        // Only the header is read: a 1×1 PNG whose header says 4000×4000 is refused for
        // its size, not for its far too few pixels.
        let e = decode_tile(&claims_size(&png_of(1, 1), 4000, 4000)).unwrap_err();
        assert!(e.contains("4000×4000 is not a map picture"), "{e}");
        assert!(decode_tile(&claims_size(&png_of(1, 1), 256, 256)).unwrap_err().contains("bad png"), "the pixels are short");
        // Fetched, it is not cached.
        fn big(_: TileKey) -> Result<Vec<u8>, IconError> {
            Ok(png_of(512, 512))
        }
        let dir = tmp_dir("size");
        let k = key(0, 50, 50);
        assert!(matches!(load_tile(&dir, k, big, decode_tile, SystemTime::now()), Err(IconError::Failed(_))));
        assert!(!tile_path(&dir, k).exists() && !none_path(&dir, k).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prune_keeps_newest_under_cap() {
        let dir = tmp_dir("prune");
        assert!(prune(&dir, 10).is_ok(), "no folder yet is nothing to prune");
        let tiles = tiles_dir(&dir);
        let base = SystemTime::now() - Duration::from_secs(3600);
        let file = |name: &str, len: usize, age_s: u64| {
            let p = tiles.join(name);
            osrs_sync::write_atomic(&p, &vec![7u8; len]).unwrap();
            std::fs::File::options().write(true).open(&p).unwrap().set_modified(base - Duration::from_secs(age_s)).unwrap();
        };
        file("0_50_50.png", 400, 0); // newest
        file("0_51_50.png", 400, 10);
        file("0_52_50.none", 0, 15);
        file("0_53_50.png", 400, 20); // over the cap
        file("0_54_50.png", 100, 30); // fits, but older than one that didn't
        file("notes.txt", 5000, 40); // not ours
        file("0_55_50.png.osrs-tmp", 10, 0); // a write going on
        file("0_56_50.png.osrs-tmp", 10, 25 * 3600); // left over
        prune(&dir, 1000).unwrap();
        let left: HashSet<String> = std::fs::read_dir(&tiles).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        let want: HashSet<String> = ["0_50_50.png", "0_51_50.png", "0_52_50.none", "0_54_50.png", "notes.txt", "0_55_50.png.osrs-tmp"].iter().map(|s| s.to_string()).collect();
        assert_eq!(left, want);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A decoder that panics fails that tile only (offline, tried again later); the
    /// workers live on and decode others.
    #[test]
    fn decoder_panic_fails_one_tile() {
        fn fragile(png: &[u8]) -> Result<egui::ColorImage, String> {
            // Floor 1's pictures are a different colour: those make it panic.
            let img = decode_tile(png)?;
            if img.pixels()[0] == egui::Color32::from_rgb(200, 0, 0) {
                panic!("decoder fell over");
            }
            Ok(img)
        }
        fn coloured(k: TileKey) -> Result<Vec<u8>, IconError> {
            let c = if k.floor == 1 { [200, 0, 0, 255] } else { [40, 90, 30, 255] };
            let mut png = Vec::new();
            image::RgbaImage::from_pixel(SIDE, SIDE, image::Rgba(c)).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
            Ok(png)
        }
        let dir = tmp_dir("panic");
        let mut tiles = MapTiles::with(&dir, coloured, WORKERS, fragile);
        let ctx = egui::Context::default();
        // More panics than workers.
        let bad: Vec<TileKey> = (0..WORKERS as u8 + 2).map(|i| key(1, 50 + i, 50)).collect();
        for &k in &bad {
            tiles.get(&ctx, k);
        }
        settle(&mut tiles, &ctx);
        for &k in &bad {
            assert!(matches!(tiles.get(&ctx, k), TileState::Offline), "{k:?}");
        }
        let good = key(0, 50, 50);
        tiles.get(&ctx, good);
        settle(&mut tiles, &ctx);
        assert!(ready(&tiles.get(&ctx, good)), "the workers still decode");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Building one starts nothing: no thread, no request, no prune.
    #[test]
    fn nothing_runs_until_a_tile_is_asked_for() {
        let dir = tmp_dir("idle");
        let mut tiles = MapTiles::new(&dir, never);
        let ctx = egui::Context::default();
        tiles.collect(&ctx);
        assert!(tiles.running.is_none() && !tiles.busy());
        assert!(!dir.exists(), "nothing written or pruned");
    }

    #[test]
    fn an_old_cached_picture_is_dated_afresh_when_used() {
        let dir = tmp_dir("touch");
        let k = key(0, 50, 50);
        osrs_sync::write_atomic(&tile_path(&dir, k), &png_of(SIDE, SIDE)).unwrap();
        let old = SystemTime::now() - Duration::from_secs(10 * 24 * 60 * 60);
        std::fs::File::options().write(true).open(tile_path(&dir, k)).unwrap().set_modified(old).unwrap();
        load_tile(&dir, k, never, decode_tile, SystemTime::now()).unwrap();
        let at = std::fs::metadata(tile_path(&dir, k)).unwrap().modified().unwrap();
        assert!(at > old + Duration::from_secs(9 * 24 * 60 * 60), "dated afresh");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
