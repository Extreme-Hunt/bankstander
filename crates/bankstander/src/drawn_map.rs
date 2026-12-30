//! The Highlights map drawn by the app from the game cache (`osrs_map`): region data
//! fetched and decoded on [`FETCH_WORKERS`] threads, chunks drawn on [`DRAW_WORKERS`],
//! at most [`MAX_UPLOADS`] chunk textures uploaded a frame; nothing of it on the UI
//! thread.
//!
//! A region on screen at `px_per_tile` is drawn at the bucket `osrs_map::bucket_for`
//! gives, in chunks of `osrs_map::chunk_tiles` tiles (at most 512 px a side), only those in
//! view. While a chunk is drawn, a ready chunk of the same region and floor at another
//! bucket covering it is shown instead (larger buckets first); "loading" only when a
//! region shows nothing. A chunk is drawn as soon as its own region decodes, with the
//! neighbours already in; each remembers the neighbours (in its version's index 5) it was
//! drawn without that its drawing reads (`osrs_map::chunk_reach`: 5 tiles past its edges,
//! and with map symbols on as far as a sprite reaches, so the south neighbour always),
//! asks for them after the regions in view, and is drawn again when one arrives, its old
//! picture shown until then.
//!
//! Map scene sprites are drawn only with the symbols choice on (Settings › "Show map
//! symbols", on by default, see [`DrawnMap::set_symbols`]); switched, every chunk is drawn
//! again with the new choice, its old picture shown until then.
//!
//! The versions are opened once (successfully) on a fetch worker, and again when the
//! menus learn of a newer cache ([`DrawnMap::newest_known`]); with none to draw from the
//! map is offline (or has no picture, if the newest is refused) and tries again after
//! [`RETRY_AFTER`]. A region not in index 5, or refused (in the good version and the
//! previous), has no picture for the run; one that can't be fetched is offline, asked
//! again after [`RETRY_AFTER`], and at once when the network is back. Only requests wait
//! on the [`Backoff`]: what is on disk is read and drawn offline too.
//!
//! About [`MAX_TEXTURE_BYTES`] of chunk textures are kept and [`MAX_REGIONS_KEPT`]
//! decoded regions (about 200 KB each), the least recently drawn let go first, never one
//! drawn this frame or the last. In a frame the map isn't drawn in (another screen, the
//! list on a phone), and as the phone app goes to the background, what was queued for it
//! is dropped and they go down to [`OFF_SCREEN_TEXTURE_BYTES`] and [`OFF_SCREEN_REGIONS`]
//! ([`DrawnMap::off_screen`]). The map's files are pruned once a run, off the UI thread,
//! once the versions are first opened (`Store::prune`: what no version in use needs
//! first).
//!
//! Settings › Map downloads the whole map ([`DrawnMap::download_all`]): every region of
//! the good version, one at a time, as background jobs of the fetch workers, taken only
//! when no job of the map's is queued and another worker stays idle, so a region the map
//! asks for always finds a worker free; a job wanting a region another job is fetching
//! waits for it a few seconds at most (`osrs_map::store::FETCH_PATIENCE`), then is offline
//! (the map view's region asked again later), so a hanging download request never holds
//! the map's worker too. Its requests go through the same [`Backoff`]:
//! offline it stops, as it does when a file can't be saved; a tap goes on from what is on
//! disk, the region it stopped at last. A region failing with the network up (its bytes
//! never match their checksum) is tried again at the run's end, then left out. A newer version adopted meanwhile plans it again. Done, what the good version doesn't
//! use is deleted (`Store::drop_old`). Its progress is in shared counters; what is on disk
//! is counted on a thread of its own, reading only. Nothing is drawn by it.
//!
//! Nothing starts (no thread, no request, no prune) until a region is first asked for,
//! or the whole map is to be downloaded; Settings' count of what is on disk reads only.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use eframe::egui;
use osrs_js5::{GroupInfo, Js5Error};
use osrs_map::{DropError, bucket_for, chunk_reach, chunk_tiles, Area, ChunkKey, Defs, Found, Image, MapError, Region, Store, Version, Versions, BUCKETS, CACHE_CAP, SIDE};

use crate::backoff::Backoff;
use crate::icons::{Done, Pool, RETRY_AFTER, STALE_FRAMES};

/// Threads fetching and decoding region data (so at most 2 requests in flight).
const FETCH_WORKERS: usize = 2;
/// Threads drawing chunks.
const DRAW_WORKERS: usize = 2;
/// Chunk textures uploaded a frame, at most.
pub(crate) const MAX_UPLOADS: usize = 4;
/// The chunk textures kept, in bytes, more only while more are drawn.
pub(crate) const MAX_TEXTURE_BYTES: usize = 64 << 20;
/// The chunk textures kept while the map isn't drawn, the most recently drawn: about a
/// phone's screenful at the opening zoom (1 MB a 512 px chunk), so coming back to the last
/// view draws at once.
pub(crate) const OFF_SCREEN_TEXTURE_BYTES: usize = 16 << 20;
/// The decoded regions kept while the map isn't drawn (about 5 MB): those of the last
/// view at the opening zoom and their neighbours.
pub(crate) const OFF_SCREEN_REGIONS: usize = 24;
/// Decoded regions kept (about 200 KB each, so up to about 29 MB): the most in view at the
/// farthest zoom on a phone, 7 × 14 (`ui::map::MAX_REGIONS`), and the ring of neighbours
/// they are drawn with, 9 × 16, so a map zoomed fully out never lets go of one it shows.
pub(crate) const MAX_REGIONS_KEPT: usize = 144;
/// One region of the map on one floor: region (`rx`, `ry`) on `floor` (0 to 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TileKey {
    pub floor: u8,
    pub rx: u8,
    pub ry: u8,
}

/// A picture to draw: the part `uv` of `tex` over `world`, in tiles (`min` the
/// south-west corner: y grows north); `uv` is in the texture's own frame (row 0 north).
#[derive(Clone)]
pub struct Piece {
    pub tex: egui::TextureHandle,
    pub world: egui::Rect,
    pub uv: egui::Rect,
}

/// What the map can draw for a region this frame.
pub enum RegionState {
    /// The pictures of the part shown that are in (maybe not all of it yet).
    Ready(Vec<Piece>),
    /// Being fetched, decoded or drawn, with nothing to show yet.
    Loading,
    /// No picture: not in the game's map data, or its data is refused.
    NoPicture,
    /// It couldn't be fetched; asked again after a while.
    Offline,
}

/// The whole-map download, as Settings › Map shows it (see [`DrawnMap::download_progress`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadState {
    /// What is on disk is being counted (or not yet).
    Counting,
    /// Not running: none, part or all of the map is on disk (stopped, or never begun).
    Idle,
    Running,
    /// Stopped: a region couldn't be fetched (offline). What is in is kept.
    Offline,
    /// The whole map of game version `.0` is on this device.
    Done(u32),
    /// The whole map of an older game version was downloaded; some regions changed since.
    Changed,
    /// Stopped: a map file couldn't be written (the disk full, say).
    SaveFailed,
}

/// The whole-map download, shared by the UI and the fetch workers.
struct Download {
    state: DownloadState,
    /// Regions in (on disk, or known refused) and regions in the good version. While a run
    /// goes, a region on disk is in once the run has read it (or needed not to); stopped,
    /// the rest on disk is counted in again.
    done: usize,
    total: usize,
    /// One more at each start, stop and new plan: a job of another run counts nothing.
    run: u32,
    /// The versions this run downloads, once planned.
    versions: Option<Versions>,
    /// The plan (the regions, what is on disk) is being made.
    planning: bool,
    /// The regions still to get, with whether each was on disk when planned: those not on
    /// disk first, then those on disk (read to learn which the good version refuses).
    todo: VecDeque<(Rx, bool)>,
    /// Jobs of the download running (of this run or an earlier one).
    in_flight: usize,
    /// Of those, this run's reading a region that was on disk when planned (an earlier
    /// run's count nothing more).
    reading_on_disk: usize,
    /// The regions the good version refuses, as found.
    refused: BTreeSet<Rx>,
    /// The frame's context, asked to repaint as the plan ends (not as each region does).
    ctx: Option<egui::Context>,
    /// What is on disk is to be counted (at first, and after the versions change).
    count_due: bool,
    counting: bool,
    /// Plans made again since the tap, its download not coming out whole.
    replans: u8,
    /// This run's failures of each region while the network was up (the server answered,
    /// but its bytes don't match their checksum, say): tried again at the run's end once,
    /// then left out.
    failed: HashMap<Rx, u8>,
    /// Regions left out of this run: it ends without calling the map whole.
    left_out: BTreeSet<Rx>,
    /// Regions that stopped or were left out of a run since the map was last whole:
    /// planned last, so one that always fails never holds back the rest.
    stuck: BTreeSet<Rx>,
    /// Tests: the region jobs handed out.
    #[cfg(test)]
    jobs: usize,
    /// Tests: the plans handed out.
    #[cfg(test)]
    plans: usize,
}

impl Default for Download {
    fn default() -> Download {
        Download {
            state: DownloadState::Counting,
            done: 0,
            total: 0,
            run: 0,
            versions: None,
            planning: false,
            todo: VecDeque::new(),
            in_flight: 0,
            reading_on_disk: 0,
            refused: BTreeSet::new(),
            ctx: None,
            count_due: true,
            counting: false,
            replans: 0,
            failed: HashMap::new(),
            left_out: BTreeSet::new(),
            stuck: BTreeSet::new(),
            #[cfg(test)]
            jobs: 0,
            #[cfg(test)]
            plans: 0,
        }
    }
}

impl Download {
    /// A new run, or none: what a job of the run before finds counts nothing.
    /// The run stops short (`state`): the regions on disk it hadn't read yet are counted
    /// in again, so the count is what is on disk, as before the run.
    fn stop(&mut self, state: DownloadState) {
        self.done += self.todo.iter().filter(|(_, on_disk)| *on_disk).count() + self.reading_on_disk;
        self.state = state;
    }

    fn restart(&mut self, state: DownloadState) {
        self.run = self.run.wrapping_add(1);
        self.reading_on_disk = 0;
        self.state = state;
        self.versions = None;
        self.planning = false;
        self.todo.clear();
        self.refused.clear();
        self.failed.clear();
        self.left_out.clear();
    }
}

/// The newest game cache id known (the menus' weekly check), asked off the UI thread.
pub(crate) type Newest = Arc<dyn Fn() -> Option<u32> + Send + Sync>;

/// Draws a chunk, with its map scene sprites or not (`osrs_map::draw_chunk`; the tests
/// swap it).
type Draw = fn(&Defs, &Area, ChunkKey, bool) -> Image;

/// A region (`rx`, `ry`).
type Rx = (u8, u8);

/// A decoded region, from `version` (`older`: the previous one, the good one refusing it).
struct Kept {
    version: Arc<Version>,
    region: Region,
    older: bool,
}

/// What the UI and the workers share.
#[derive(Default)]
struct Shared {
    /// The versions drawn from, with their generation (one more each time they change):
    /// a region found with older ones is not kept.
    versions: Mutex<(u64, Versions)>,
    /// The decoded regions kept.
    regions: Mutex<HashMap<Rx, Arc<Kept>>>,
    /// The newest cache the menus learnt of (0: none).
    known: AtomicU32,
    /// Chunks are drawn with their map scene sprites (see [`DrawnMap::set_symbols`]).
    symbols: AtomicBool,
    /// The whole-map download.
    download: Mutex<Download>,
}

/// `m`'s guard, also after a thread panicked holding it.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A fetch worker's job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Job {
    Versions,
    Region(u8, u8),
    /// The whole-map download's plan, of run `.0`: the versions, the regions on disk.
    Plan(u32),
    /// A region of the whole-map download of run `run`, on disk when planned or not.
    Download { rx: u8, ry: u8, run: u32, on_disk: bool },
}

/// What a fetch worker found, with the backoff's recoveries when it began (an offline
/// failure from a spell over since is not one).
enum Fetched {
    Versions(Result<Versions, MapError>, u64),
    Region { found: Result<Found, MapError>, generation: u64, epoch: u64 },
    /// A download job's own end (its result is in the shared [`Download`]).
    Downloaded,
}

/// A chunk drawn: its picture, the neighbours missing from it, the version and `older`
/// of its region, the generation of the versions when it was begun (one drawn from
/// versions replaced meanwhile is drawn again) and the symbols choice it was drawn with
/// (likewise).
struct Drawn {
    image: egui::ColorImage,
    without: Vec<Rx>,
    version: u32,
    older: bool,
    generation: u64,
    symbols: bool,
}

/// The workers and what they send back, once started.
struct Running {
    store: Arc<Store>,
    fetches: Pool<Job>,
    fetched: Receiver<(Job, Done<Fetched>)>,
    draws: Pool<ChunkKey>,
    drawn: Receiver<(ChunkKey, Done<Option<Drawn>>)>,
}

/// An uploaded chunk.
struct Chunk {
    tex: egui::TextureHandle,
    /// The last frame it was drawn in.
    used: u64,
    /// The neighbours it was drawn without (see [`Drawn`]).
    without: Vec<Rx>,
    version: u32,
    older: bool,
    /// Drawn with its map scene sprites.
    symbols: bool,
    /// To be drawn again (a neighbour arrived, the versions or the symbols choice
    /// changed); shown meanwhile.
    stale: bool,
}

/// [`osrs_map::Fetch`] through the [`Backoff`]: offline, requests wait; reads from disk
/// never come here.
struct Gated {
    inner: Arc<dyn osrs_map::Fetch>,
    backoff: Arc<Backoff>,
}

impl Gated {
    fn request(&self, f: impl FnOnce() -> Result<Vec<u8>, Js5Error>) -> Result<Vec<u8>, Js5Error> {
        let held = || Js5Error::Http("offline: waiting before asking again".into());
        self.backoff.request("map data", f, |e| matches!(e, Js5Error::Http(_)), held)
    }
}

impl osrs_map::Fetch for Gated {
    fn reference_table(&self, cache: u32, index: u32) -> Result<Vec<u8>, Js5Error> {
        self.request(|| self.inner.reference_table(cache, index))
    }

    fn group(&self, cache: u32, index: u32, g: &GroupInfo) -> Result<Vec<u8>, Js5Error> {
        self.request(|| self.inner.group(cache, index, g))
    }
}

/// The fetch of an app built without the network (every test's): every request fails
/// as offline.
struct NoNetwork;

impl osrs_map::Fetch for NoNetwork {
    fn reference_table(&self, _: u32, _: u32) -> Result<Vec<u8>, Js5Error> {
        Err(Js5Error::Http("no network".into()))
    }

    fn group(&self, _: u32, _: u32, _: &GroupInfo) -> Result<Vec<u8>, Js5Error> {
        Err(Js5Error::Http("no network".into()))
    }
}

/// Every request fails as offline.
pub(crate) fn no_network() -> Arc<dyn osrs_map::Fetch> {
    Arc::new(NoNetwork)
}

pub struct DrawnMap {
    /// The app's cache folder (the map's files in `<dir>/map`).
    dir: PathBuf,
    fetch: Arc<dyn osrs_map::Fetch>,
    newest: Newest,
    fetch_workers: usize,
    draw: Draw,
    /// Started at the first [`DrawnMap::get`].
    running: Option<Running>,
    shared: Arc<Shared>,
    backoff: Arc<Backoff>,
    /// The backoff's spells ended, as last seen: one more, and what was offline is asked
    /// for again at once.
    recoveries: u64,
    /// The frame regions were last asked in.
    frame: u64,
    /// The frame the housekeeping last ran in (once a frame, however many regions shown).
    collected: Option<u64>,
    /// The last frame the map was drawn in (a region asked for).
    shown: Option<u64>,
    /// The app was in the background at the last [`DrawnMap::off_screen`].
    away: bool,
    /// The versions drawn from, once opened.
    versions: Option<Versions>,
    /// The versions are to be opened (again): at first, after a failure or when a newer
    /// cache is known.
    versions_due: bool,
    versions_asked: bool,
    /// The last failure to open any version, and whether it was offline (else refused).
    versions_failed: Option<(Instant, bool)>,
    /// Regions queued or being fetched, with the last frame each was wanted in.
    fetching: HashMap<Rx, u64>,
    /// The last frame each kept region was used in.
    region_used: HashMap<Rx, u64>,
    /// No picture (absent or refused): not asked again this run.
    none: HashSet<Rx>,
    /// When each region last failed (offline): asked again after [`RETRY_AFTER`].
    offline: HashMap<Rx, Instant>,
    chunks: HashMap<ChunkKey, Chunk>,
    /// Chunks queued, being drawn or waiting for upload, with the last frame each was
    /// wanted in.
    drawing: HashMap<ChunkKey, u64>,
    /// Chunks drawn, waiting for upload (at most [`MAX_UPLOADS`] a frame).
    uploads: VecDeque<(ChunkKey, Drawn)>,
    /// The frame of the last upload, and the uploads in it.
    uploaded: (u64, usize),
    /// Chunks whose drawing panicked: not drawn again this run.
    broken: HashSet<ChunkKey>,
    /// The files were pruned this run (once the versions were first opened).
    pruned: bool,
    /// The last frame a region from the previous version was shown in.
    older_in: Option<u64>,
    /// How long a job waits for another job's fetch of a file it wants: past it, offline
    /// ([`std::time::Duration::from_secs(4)`]; shorter in tests).
    patience: std::time::Duration,
    /// Tests: how many times each region was decoded.
    #[cfg(test)]
    decoded: HashMap<Rx, usize>,
    /// Tests: how many times the housekeeping ran.
    #[cfg(test)]
    collects: u64,
}

impl DrawnMap {
    /// The map drawn from data cached under `cache_dir/map`, what is missing got with
    /// `fetch` (the app: `osrs_map::OpenRs2Fetch`), the newest cache from `newest`. Starts
    /// nothing: the workers start, and the files are pruned, at the first
    /// [`DrawnMap::get`].
    pub fn new(cache_dir: &Path, fetch: Arc<dyn osrs_map::Fetch>, newest: Newest) -> DrawnMap {
        DrawnMap::with(cache_dir, fetch, newest, FETCH_WORKERS, osrs_map::draw_chunk)
    }

    fn with(cache_dir: &Path, fetch: Arc<dyn osrs_map::Fetch>, newest: Newest, fetch_workers: usize, draw: Draw) -> DrawnMap {
        DrawnMap {
            dir: cache_dir.to_path_buf(),
            fetch,
            newest,
            fetch_workers,
            draw,
            running: None,
            shared: Arc::new(Shared { symbols: AtomicBool::new(true), ..Shared::default() }),
            backoff: Arc::default(),
            recoveries: 0,
            frame: 0,
            collected: None,
            shown: None,
            away: false,
            versions: None,
            versions_due: true,
            versions_asked: false,
            patience: osrs_map::store::FETCH_PATIENCE,
            versions_failed: None,
            fetching: HashMap::new(),
            region_used: HashMap::new(),
            none: HashSet::new(),
            offline: HashMap::new(),
            chunks: HashMap::new(),
            drawing: HashMap::new(),
            uploads: VecDeque::new(),
            uploaded: (0, 0),
            broken: HashSet::new(),
            pruned: false,
            older_in: None,
            #[cfg(test)]
            decoded: HashMap::new(),
            #[cfg(test)]
            collects: 0,
        }
    }

    /// What there is to draw of `key` this frame, `shown` (the world rect of this region
    /// in view, in tiles, y north) at `px_per_tile` screen pixels a tile. Never blocks:
    /// what is missing is queued. `Ready` with no pieces when `shown` touches no chunk of
    /// the region.
    pub fn get(&mut self, ctx: &egui::Context, key: TileKey, px_per_tile: f32, shown: egui::Rect) -> RegionState {
        self.start();
        self.collect(ctx);
        self.ask_versions(ctx);
        let frame = self.frame;
        self.shown = Some(frame);
        let r = (key.rx, key.ry);
        let wanted = chunks_in(key, bucket_for(px_per_tile), shown);
        if wanted.is_empty() {
            return RegionState::Ready(Vec::new());
        }
        let (mut pieces, mut to_draw, mut need, mut older) = (Vec::new(), Vec::new(), Vec::new(), false);
        for k in wanted {
            if let Some(c) = self.chunks.get_mut(&k) {
                c.used = frame;
                older |= c.older;
                need.extend_from_slice(&c.without);
                if c.stale {
                    to_draw.push(k);
                }
                pieces.push(piece(&c.tex, k, k));
            } else {
                to_draw.push(k);
                pieces.extend(self.fallback(k, &mut older));
            }
        }
        let loaded = lock(&self.shared.regions).get(&r).cloned();
        if let Some(kept) = &loaded {
            older |= kept.older;
            self.touch_around(r);
            for k in to_draw {
                self.ask_draw(ctx, k);
            }
        } else if !to_draw.is_empty() {
            self.ask_region(ctx, r, frame);
        }
        // Neighbours after the regions in view: wanted a frame back.
        for nb in need {
            if lock(&self.shared.regions).contains_key(&nb) {
                self.region_used.insert(nb, frame);
            } else {
                self.ask_region(ctx, nb, frame.saturating_sub(1));
            }
        }
        if older {
            self.older_in = Some(frame);
        }
        if !pieces.is_empty() {
            RegionState::Ready(pieces)
        } else if self.none.contains(&r) {
            RegionState::NoPicture
        } else if self.versions.is_none() {
            match self.versions_failed {
                Some((_, true)) => RegionState::Offline,
                Some((_, false)) => RegionState::NoPicture,
                None => RegionState::Loading,
            }
        } else if self.offline.contains_key(&r) {
            RegionState::Offline
        } else {
            RegionState::Loading
        }
    }

    /// Whether the map is from an older game version: the newest is refused, or a region
    /// shown this frame came from the previous version.
    pub fn older(&self) -> bool {
        self.versions.as_ref().is_some_and(|v| v.newest_refused) || self.older_in == Some(self.frame)
    }

    /// The menus learnt of a newer cache: the versions are opened again in the background
    /// (what is drawn stays until they are).
    pub fn newest_known(&mut self, cache_id: u32) {
        self.shared.known.fetch_max(cache_id, Ordering::SeqCst);
        self.versions_due = true;
        self.versions_failed = None;
    }

    /// Draws the map scene sprites (trees, rocks, ladders…) or not, from now on (Settings ›
    /// "Show map symbols"; on until set). A change draws every chunk drawn with the other
    /// choice again, each shown until its new picture is in, as a version change does.
    pub fn set_symbols(&mut self, on: bool) {
        if self.shared.symbols.swap(on, Ordering::SeqCst) != on {
            for c in self.chunks.values_mut().filter(|c| c.symbols != on) {
                c.stale = true;
            }
        }
    }

    /// Downloads every region of the good version not on disk (Settings › Map), in the
    /// background (see the module's notes); running already, nothing changes.
    pub fn download_all(&mut self, ctx: &egui::Context) {
        self.start();
        let mut dl = lock(&self.shared.download);
        if dl.state == DownloadState::Running {
            return;
        }
        dl.restart(DownloadState::Running);
        // The run's plan counts what is on disk.
        dl.count_due = false;
        dl.replans = 0;
        dl.ctx = Some(ctx.clone());
        drop(dl);
        if let Some(running) = &self.running {
            running.fetches.kick();
        }
    }

    /// Stops the download: the region being fetched is kept, no other is asked for.
    pub fn stop_download(&mut self) {
        let mut dl = lock(&self.shared.download);
        if dl.state == DownloadState::Running {
            dl.stop(DownloadState::Idle);
            dl.restart(DownloadState::Idle);
        }
    }

    /// The download's regions in (on disk, or refused by the good version), of all of
    /// them, and its state. Never blocks: read from what the workers share; what is on
    /// disk is counted, when due, on a thread of its own (reading only, asking nothing),
    /// `ctx` asked to repaint when it is.
    pub fn download_progress(&mut self, ctx: &egui::Context) -> (usize, usize, DownloadState) {
        let mut dl = lock(&self.shared.download);
        if dl.count_due && !dl.counting && dl.state != DownloadState::Running {
            dl.count_due = false;
            dl.counting = true;
            let (run, dir, versions, shared, ctx) = (dl.run, self.dir.clone(), self.versions.clone(), Arc::clone(&self.shared), ctx.clone());
            std::thread::spawn(move || {
                let (done, total, state) = count_on_disk(&dir, versions);
                let mut dl = lock(&shared.download);
                dl.counting = false;
                if dl.run == run && dl.state != DownloadState::Running {
                    (dl.done, dl.total, dl.state) = (done, total, state);
                }
                drop(dl);
                ctx.request_repaint();
            });
        }
        (dl.done, dl.total, dl.state)
    }

    /// Housekeeping for a frame the map isn't drawn in (the app calls it every frame,
    /// after the screens; a frame that drew the map is left alone, but for the first frame
    /// `away`: the app gone to the background). The jobs queued for the map are dropped unrun, what the
    /// workers send back is taken in (regions kept, chunks drawn let go: drawn again when
    /// shown), and the textures and regions kept go down to [`OFF_SCREEN_TEXTURE_BYTES`]
    /// and [`OFF_SCREEN_REGIONS`], the most recently drawn kept. The whole-map download
    /// goes on: its jobs are not the map's, and it counts what is on disk.
    pub fn off_screen(&mut self, ctx: &egui::Context, away: bool) {
        // Once as it goes away: frames drawn while away (a shade pulled over it) draw it
        // again, never trimmed and drawn again frame after frame.
        let went_away = away && !self.away;
        self.away = away;
        let Some(running) = &self.running else { return };
        if self.shown == Some(ctx.cumulative_frame_nr()) && !went_away {
            return;
        }
        for job in running.fetches.clear() {
            match job {
                Job::Region(rx, ry) => {
                    self.fetching.remove(&(rx, ry));
                }
                Job::Versions => {
                    self.versions_asked = false;
                    self.versions_due = true;
                }
                Job::Plan(_) | Job::Download { .. } => {}
            }
        }
        for k in running.draws.clear() {
            self.drawing.remove(&k);
        }
        self.receive();
        for (k, _) in std::mem::take(&mut self.uploads) {
            self.drawing.remove(&k);
        }
        self.evict(OFF_SCREEN_TEXTURE_BYTES, OFF_SCREEN_REGIONS, false);
        if went_away {
            log::info!("map: the app went to the background; kept {} MB of map pictures", self.texture_bytes() >> 20);
        }
    }

    /// Whether the map scene sprites are drawn (see [`DrawnMap::set_symbols`]).
    #[cfg(test)]
    pub fn symbols(&self) -> bool {
        self.shared.symbols.load(Ordering::SeqCst)
    }

    /// Whether anything is still being opened, fetched, drawn or uploaded (tests: the map
    /// needs no repaints of its own, the workers ask for one when a job is done).
    #[cfg(test)]
    pub fn busy(&self) -> bool {
        self.versions_asked || !self.fetching.is_empty() || !self.drawing.is_empty()
    }

    /// The workers, started (and the files pruned, on a thread of their own) if they
    /// weren't.
    fn start(&mut self) {
        if self.running.is_some() {
            return;
        }
        let gated: Arc<dyn osrs_map::Fetch> = Arc::new(Gated { inner: Arc::clone(&self.fetch), backoff: Arc::clone(&self.backoff) });
        let store = Arc::new(Store::new(&self.dir, gated).with_patience(self.patience));
        let (tx, fetched) = channel();
        let (shared, backoff, newest, job_store) = (Arc::clone(&self.shared), Arc::clone(&self.backoff), Arc::clone(&self.newest), Arc::clone(&store));
        let job = move |job, _| {
            let epoch = backoff.recoveries();
            let open = || {
                let known = Some(shared.known.load(Ordering::SeqCst)).filter(|&k| k != 0);
                job_store.versions(newest().max(known))
            };
            match job {
                Job::Versions => Fetched::Versions(open(), epoch),
                Job::Region(rx, ry) => {
                    let (generation, vs) = lock(&shared.versions).clone();
                    Fetched::Region { found: job_store.find_region(&vs, rx, ry), generation, epoch }
                }
                Job::Plan(run) => {
                    // The versions of version.txt as they are now (a newer one adopted
                    // since the map last asked included), sent back for the map to take. A
                    // panic is a refusal: the download is never left running on nothing.
                    let vs = std::panic::catch_unwind(std::panic::AssertUnwindSafe(open))
                        .unwrap_or_else(|_| Err(MapError::Refused("opening the versions for the whole-map download panicked".into())));
                    plan(&shared, &job_store, run, vs.clone());
                    Fetched::Versions(vs, epoch)
                }
                Job::Download { rx, ry, run, on_disk } => {
                    let vs = {
                        let dl = lock(&shared.download);
                        dl.versions.clone().filter(|_| dl.run == run)
                    };
                    let found = vs.map(|vs| {
                        let found = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job_store.find_region(&vs, rx, ry)));
                        let found = found.unwrap_or_else(|_| Err(MapError::Refused(format!("reading region {rx}_{ry} panicked"))));
                        // Read from the good version but not on disk: its write failed.
                        let saved = !matches!(found, Ok(Found::Here { older: false, .. })) || vs.good.as_ref().is_some_and(|g| job_store.on_disk(g, rx, ry));
                        // Offline with requests held back after it: the network is down
                        // (or the server refuses this one), not only this region's bytes.
                        let spell = backoff.spell.lock().unwrap_or_else(|e| e.into_inner()).failed_at.is_some();
                        Got { found, saved, spell }
                    });
                    downloaded(&shared, &job_store, run, (rx, ry), on_disk, found);
                    Fetched::Downloaded
                }
            }
        };
        // At most one download job at a time (and the pool hands one out only while
        // another worker stays idle, for the map's own).
        let (shared, at_once) = (Arc::clone(&self.shared), self.fetch_workers.saturating_sub(1).max(1));
        let idle = move || {
            let mut dl = lock(&shared.download);
            if dl.state != DownloadState::Running || dl.in_flight >= at_once {
                return None;
            }
            let ctx = dl.ctx.clone()?;
            // Only the plan's end asks for a repaint (the map takes the versions it opened):
            // the region jobs feed no screen, and Settings asks for its own while shown.
            let (job, ctx) = if dl.versions.is_none() {
                if dl.planning {
                    return None;
                }
                dl.planning = true;
                #[cfg(test)]
                {
                    dl.plans += 1;
                }
                (Job::Plan(dl.run), Some(ctx))
            } else {
                let ((rx, ry), on_disk) = dl.todo.pop_front()?;
                #[cfg(test)]
                {
                    dl.jobs += 1;
                }
                dl.reading_on_disk += usize::from(on_disk);
                (Job::Download { rx, ry, run: dl.run, on_disk }, None)
            };
            dl.in_flight += 1;
            Some((job, ctx))
        };
        let fetches = Pool::start_with_idle(self.fetch_workers, tx, job, idle);
        let (tx, drawn) = channel();
        let (shared, draw) = (Arc::clone(&self.shared), self.draw);
        let draws = Pool::start(DRAW_WORKERS, tx, move |k, _| draw_job(&shared, draw, k));
        self.running = Some(Running { store, fetches, fetched, draws, drawn });
    }

    /// The housekeeping, once a frame: what the workers sent taken in, drawn chunks
    /// uploaded, what is over the budgets let go.
    fn collect(&mut self, ctx: &egui::Context) {
        let Some(running) = &self.running else { return };
        let frame = ctx.cumulative_frame_nr();
        if self.collected == Some(frame) {
            return;
        }
        self.collected = Some(frame);
        #[cfg(test)]
        {
            self.collects += 1;
        }
        self.frame = frame;
        running.fetches.now(frame);
        running.draws.now(frame);
        let recoveries = self.backoff.recoveries();
        if recoveries != self.recoveries {
            // Back online: what failed is asked for again at once.
            self.recoveries = recoveries;
            self.offline.clear();
            self.versions_failed = None;
        }
        self.receive();
        self.upload(ctx);
        self.evict(MAX_TEXTURE_BYTES, MAX_REGIONS_KEPT, true);
    }

    /// Takes in what the workers sent back: versions and regions at once, drawn chunks
    /// into the upload queue.
    fn receive(&mut self) {
        let Some(running) = &self.running else { return };
        let fetched: Vec<_> = running.fetched.try_iter().collect();
        let drawn: Vec<_> = running.drawn.try_iter().collect();
        for (job, done) in fetched {
            self.fetched(job, done);
        }
        for (k, done) in drawn {
            match done {
                Done::Ran(Some(d)) => self.uploads.push_back((k, d)),
                // Its region was let go meanwhile: asked for again when shown.
                Done::Ran(None) | Done::Dropped => {
                    self.drawing.remove(&k);
                }
                Done::Panicked(e) => {
                    log::warn!("map: drawing {k:?}: {e}");
                    self.drawing.remove(&k);
                    self.broken.insert(k);
                }
            }
        }
    }

    fn fetched(&mut self, job: Job, done: Done<Fetched>) {
        let now = Instant::now();
        match (job, done) {
            (Job::Versions, done) => {
                self.versions_asked = false;
                match done {
                    Done::Ran(Fetched::Versions(Ok(vs), _)) => {
                        self.versions_failed = None;
                        self.adopt(vs);
                    }
                    Done::Ran(Fetched::Versions(Err(e), epoch)) => {
                        self.versions_due = true;
                        let offline = matches!(e, MapError::Offline(_));
                        // Offline in a spell that ended meanwhile: opened again at once.
                        if !offline || epoch == self.recoveries {
                            self.versions_failed = Some((now, offline));
                        }
                        if !offline {
                            log::warn!("map: no game version to draw from: {e}");
                        }
                    }
                    Done::Panicked(e) => {
                        log::warn!("map: opening the versions: {e}");
                        self.versions_due = true;
                        self.versions_failed = Some((now, true));
                    }
                    Done::Ran(Fetched::Region { .. } | Fetched::Downloaded) | Done::Dropped => self.versions_due = true,
                }
            }
            // The download opened the versions: the map takes them (other versions than
            // its own plan the download again), unless it took newer ones meanwhile.
            (Job::Plan(_), Done::Ran(Fetched::Versions(Ok(mut vs), _))) => {
                let id = |v: &Versions| v.good.as_ref().map(|g| g.cache_id);
                // The same versions, opened maybe before the newest was refused: what the
                // map knows of that refusal stays.
                if let Some(own) = self.versions.as_ref().filter(|own| id(own) == id(&vs)) {
                    vs.newest_refused |= own.newest_refused;
                }
                if self.versions.as_ref().is_none_or(|own| id(&vs) >= id(own)) {
                    self.versions_failed = None;
                    self.adopt(vs);
                }
            }
            (Job::Plan(_) | Job::Download { .. }, _) => {}
            (Job::Region(rx, ry), done) => {
                let r = (rx, ry);
                self.fetching.remove(&r);
                let generation = lock(&self.shared.versions).0;
                match done {
                    Done::Ran(Fetched::Region { generation: g, .. }) if g != generation => {}
                    Done::Ran(Fetched::Region { found: Ok(Found::Here { version, region, older }), .. }) => {
                        self.offline.remove(&r);
                        #[cfg(test)]
                        {
                            *self.decoded.entry(r).or_default() += 1;
                        }
                        let id = version.cache_id;
                        lock(&self.shared.regions).insert(r, Arc::new(Kept { version, region, older }));
                        self.region_used.insert(r, self.frame);
                        for c in self.chunks.values_mut().filter(|c| c.version == id && c.without.contains(&r)) {
                            c.stale = true;
                        }
                    }
                    Done::Ran(Fetched::Region { found: Ok(Found::Absent), .. }) => self.no_picture(r),
                    Done::Ran(Fetched::Region { found: Err(MapError::Refused(e)), .. }) => {
                        log::warn!("map: region {rx}_{ry}: {e}");
                        self.no_picture(r);
                    }
                    // Offline in a spell that ended meanwhile: asked for again at the next get.
                    Done::Ran(Fetched::Region { found: Err(MapError::Offline(_)), epoch, .. }) if epoch != self.recoveries => {}
                    Done::Ran(Fetched::Region { found: Err(MapError::Offline(_)), .. }) => {
                        self.offline.insert(r, now);
                    }
                    Done::Panicked(e) => {
                        log::warn!("map: region {rx}_{ry}: {e}");
                        self.offline.insert(r, now);
                    }
                    Done::Ran(Fetched::Versions(..) | Fetched::Downloaded) | Done::Dropped => {}
                }
            }
        }
    }

    /// Region `r` has no picture this run; any chunk of it drawn before is let go.
    fn no_picture(&mut self, r: Rx) {
        self.offline.remove(&r);
        self.none.insert(r);
        self.chunks.retain(|k, _| (k.rx, k.ry) != r);
    }

    /// Takes `vs` as the versions drawn from. When they changed (a newer cache adopted),
    /// the regions are read again and every chunk drawn again, each shown until then.
    fn adopt(&mut self, vs: Versions) {
        let ids = |v: &Versions| (v.good.as_ref().map(|g| g.cache_id), v.previous.as_ref().map(|p| p.cache_id), v.previous_id);
        let changed = self.versions.as_ref().is_none_or(|old| ids(old) != ids(&vs));
        let mut shared = lock(&self.shared.versions);
        if changed {
            shared.0 += 1;
            if self.versions.is_some() {
                lock(&self.shared.regions).clear();
                self.region_used.clear();
                self.none.clear();
                self.offline.clear();
                for c in self.chunks.values_mut() {
                    c.stale = true;
                }
            }
        }
        shared.1 = vs.clone();
        drop(shared);
        if changed && self.versions.is_some() {
            // Other versions: a download running plans again with them, unless it planned
            // with them (its own plan opened them); what is on disk is counted again.
            let mut dl = lock(&self.shared.download);
            let planned_with_these = dl.versions.as_ref().is_some_and(|v| ids(v) == ids(&vs));
            if dl.state != DownloadState::Running {
                dl.count_due = true;
            } else if !planned_with_these {
                // What is on disk counted in first, as at a stop: the new plan counts again.
                dl.stop(DownloadState::Running);
                dl.restart(DownloadState::Running);
                drop(dl);
                if let Some(running) = &self.running {
                    running.fetches.kick();
                }
            }
        }
        if !self.pruned {
            if let Some(running) = &self.running {
                self.pruned = true;
                let (store, vs) = (Arc::clone(&running.store), vs.clone());
                std::thread::spawn(move || {
                    if let Err(e) = store.prune(&vs, CACHE_CAP) {
                        log::warn!("pruning the map's files: {e}");
                    }
                });
            }
        }
        self.versions = Some(vs);
    }

    /// Opens the versions if they are due (and not waiting after a failure).
    fn ask_versions(&mut self, ctx: &egui::Context) {
        let Some(running) = &self.running else { return };
        if self.versions_asked {
            running.fetches.want(Job::Versions, true, self.frame);
        } else if self.versions_due && self.versions_failed.is_none_or(|(at, _)| at.elapsed() >= RETRY_AFTER) {
            running.fetches.ask(ctx, Job::Versions, true, self.frame);
            self.versions_due = false;
            self.versions_asked = true;
        }
    }

    /// Queues region `r`, wanted in frame `wanted`, unless it is known to have no
    /// picture, failed lately, or there are no versions yet.
    fn ask_region(&mut self, ctx: &egui::Context, r: Rx, wanted: u64) {
        let Some(running) = &self.running else { return };
        if self.versions.is_none() || self.none.contains(&r) {
            return;
        }
        if let Some(w) = self.fetching.get_mut(&r) {
            if *w < wanted {
                *w = wanted;
                running.fetches.want(Job::Region(r.0, r.1), true, wanted);
            }
            return;
        }
        if self.offline.get(&r).is_some_and(|at| at.elapsed() < RETRY_AFTER) {
            return;
        }
        running.fetches.ask(ctx, Job::Region(r.0, r.1), true, wanted);
        self.fetching.insert(r, wanted);
    }

    /// Queues chunk `k` to be drawn, or says this frame still wants it.
    fn ask_draw(&mut self, ctx: &egui::Context, k: ChunkKey) {
        let Some(running) = &self.running else { return };
        if self.broken.contains(&k) {
            return;
        }
        match self.drawing.get_mut(&k) {
            Some(w) => {
                *w = self.frame;
                running.draws.want(k, true, self.frame);
            }
            None => {
                running.draws.ask(ctx, k, true, self.frame);
                self.drawing.insert(k, self.frame);
            }
        }
    }

    /// Region `r` and its neighbours kept are used this frame.
    fn touch_around(&mut self, r: Rx) {
        let regions = lock(&self.shared.regions);
        for dx in 0..3 {
            for dy in 0..3 {
                if let Some(nb) = neighbour(r, dx, dy).filter(|nb| regions.contains_key(nb)) {
                    self.region_used.insert(nb, self.frame);
                }
            }
        }
    }

    /// The pieces of a ready chunk at another bucket covering `k` (larger buckets first),
    /// cropped to `k`: one chunk at a smaller bucket, or all of those at a larger one.
    fn fallback(&mut self, k: ChunkKey, older: &mut bool) -> Vec<Piece> {
        let n = u32::from(chunk_tiles(k.bucket));
        let (x0, y0) = (u32::from(k.cx) * n, u32::from(k.cy) * n);
        for &b in BUCKETS.iter().rev().filter(|&&b| b != k.bucket) {
            let m = u32::from(chunk_tiles(b));
            let span = (n / m).max(1);
            let covering: Vec<ChunkKey> =
                (0..span).flat_map(|i| (0..span).map(move |j| ChunkKey { bucket: b, cx: (x0 / m + i) as u8, cy: (y0 / m + j) as u8, ..k })).collect();
            if covering.iter().all(|c| self.chunks.contains_key(c)) {
                let frame = self.frame;
                return covering
                    .iter()
                    .filter_map(|c| {
                        let chunk = self.chunks.get_mut(c)?;
                        chunk.used = frame;
                        *older |= chunk.older;
                        Some(piece(&chunk.tex, *c, k))
                    })
                    .collect();
            }
        }
        Vec::new()
    }

    /// Uploads drawn chunks, at most [`MAX_UPLOADS`] a frame (a repaint asked for while
    /// more wait); one no frame asked for lately is let go.
    fn upload(&mut self, ctx: &egui::Context) {
        let frame = self.frame;
        if self.uploaded.0 != frame {
            self.uploaded = (frame, 0);
        }
        while self.uploaded.1 < MAX_UPLOADS {
            let Some((k, d)) = self.uploads.pop_front() else { break };
            let wanted = self.drawing.remove(&k).unwrap_or(0);
            if frame.saturating_sub(wanted) > STALE_FRAMES {
                continue;
            }
            // Drawn from versions replaced meanwhile, with the other symbols choice, or
            // without a neighbour that arrived while it was drawn: drawn again (shown
            // until then).
            let stale = d.generation != lock(&self.shared.versions).0 || d.symbols != self.shared.symbols.load(Ordering::SeqCst) || {
                let regions = lock(&self.shared.regions);
                d.without.iter().any(|nb| regions.get(nb).is_some_and(|r| r.version.cache_id == d.version))
            };
            let name = format!("map-{}-{}-{}-{}-{}-{}", k.floor, k.rx, k.ry, k.bucket, k.cx, k.cy);
            let tex = ctx.load_texture(name, d.image, egui::TextureOptions::LINEAR);
            self.chunks.insert(k, Chunk { tex, used: frame, without: d.without, version: d.version, older: d.older, symbols: d.symbols, stale });
            self.uploaded.1 += 1;
        }
        if !self.uploads.is_empty() {
            ctx.request_repaint();
        }
    }

    /// Lets go of the least recently drawn chunk textures over `max_bytes` and regions
    /// over `max_regions`; with `shown`, never one drawn this frame or the last (a frame
    /// asks for its regions one by one, so those not asked yet this frame were drawn the
    /// last): a map showing more keeps them all.
    fn evict(&mut self, max_bytes: usize, max_regions: usize, shown: bool) {
        let frame = self.frame;
        let old = |used: u64| !shown || used.saturating_add(1) < frame;
        let mut bytes = self.texture_bytes();
        while bytes > max_bytes {
            let Some(k) = self.chunks.iter().filter(|(_, c)| old(c.used)).min_by_key(|(_, c)| c.used).map(|(k, _)| *k) else { break };
            if let Some(c) = self.chunks.remove(&k) {
                bytes = bytes.saturating_sub(c.tex.byte_size());
            }
        }
        let mut regions = lock(&self.shared.regions);
        while regions.len() > max_regions {
            let used = |r: &Rx| self.region_used.get(r).copied().unwrap_or(0);
            let Some(r) = regions.keys().filter(|r| old(used(r))).min_by_key(|r| used(r)).copied() else { break };
            regions.remove(&r);
            self.region_used.remove(&r);
        }
    }

    /// The bytes of the chunk textures kept.
    fn texture_bytes(&self) -> usize {
        self.chunks.values().map(|c| c.tex.byte_size()).sum()
    }

    /// How many times each region was decoded (and kept).
    #[cfg(test)]
    pub(crate) fn decoded_for_test(&self) -> HashMap<Rx, usize> {
        self.decoded.clone()
    }

    #[cfg(test)]
    fn neighbour_pending(&self, r: Rx) -> bool {
        self.fetching.contains_key(&r)
    }

    #[cfg(test)]
    fn region_loaded(&self, r: Rx) -> bool {
        lock(&self.shared.regions).contains_key(&r)
    }

    /// Regions queued or being fetched.
    #[cfg(test)]
    pub(crate) fn fetching_for_test(&self) -> usize {
        self.fetching.len()
    }

    /// Tests: what is on disk counted (none due or going on).
    #[cfg(test)]
    pub(crate) fn counted_for_test(&self) -> bool {
        let dl = lock(&self.shared.download);
        !dl.count_due && !dl.counting
    }

    #[cfg(test)]
    fn regions_kept(&self) -> usize {
        lock(&self.shared.regions).len()
    }

    #[cfg(test)]
    fn waiting_uploads(&self) -> usize {
        self.uploads.len()
    }
}

/// The regions of `vs`'s good version on disk (or refused by it, as the last whole-map
/// download of that version found, or a download job before, in `read.txt`), of all of
/// them, and the download's state as that makes it: done when all are in, changed
/// when an older version's whole map was downloaded. Reads only (`versions`, or with none
/// those of `version.txt`): asks nothing. A run's own count agrees with it.
fn count_on_disk(dir: &Path, versions: Option<Versions>) -> (usize, usize, DownloadState) {
    let store = Store::new(dir, no_network());
    let good = versions.and_then(|v| v.good).or_else(|| store.versions(None).ok().and_then(|v| v.good));
    let Some(good) = good else { return (0, 0, DownloadState::Idle) };
    let whole = store.whole();
    let mut refused = whole.as_ref().filter(|w| w.cache_id == good.cache_id).map(|w| w.refused.clone()).unwrap_or_default();
    refused.extend(store.read_so_far(good.cache_id).into_iter().filter(|&(_, r)| r).map(|(rx, _)| rx));
    let regions = good.regions();
    let done = regions.iter().filter(|&&(rx, ry)| refused.contains(&(rx, ry)) || store.on_disk(&good, rx, ry)).count();
    let state = if done == regions.len() && done > 0 {
        DownloadState::Done(good.cache_id)
    } else if whole.is_some_and(|w| w.cache_id < good.cache_id) {
        DownloadState::Changed
    } else {
        DownloadState::Idle
    };
    (done, regions.len(), state)
}

/// The download's plan for run `run` from versions `vs`: the regions of the good version,
/// those not on disk first, then those on disk (read to learn whether the good version
/// refuses them), then those that stopped or were left out of a run before; those the last
/// whole-map download of the same version found refused, and those a download read
/// already (`read.txt`: still on disk, or refused), are counted in and not asked again. Offline,
/// the download stops.
fn plan(shared: &Shared, store: &Store, run: u32, vs: Result<Versions, MapError>) {
    // A panic is a refusal: the download is never left running with nothing to run.
    let panicked = || MapError::Refused("planning the whole-map download panicked".into());
    // Regions that stopped or were left out of a run before go last; those read by a run
    // before (this version's) are counted in unread.
    let stuck = lock(&shared.download).stuck.clone();
    let planned = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| vs.and_then(|vs| {
        let good = vs.good.clone().ok_or_else(|| MapError::Offline("no map version yet".into()))?;
        let mut known = store.whole().filter(|w| w.cache_id == good.cache_id).map(|w| w.refused).unwrap_or_default();
        let read = store.read_so_far(good.cache_id);
        let (mut missing, mut there, mut last) = (VecDeque::new(), Vec::new(), Vec::new());
        let total = good.regions().len();
        for r in good.regions() {
            if known.contains(&r) {
                continue;
            }
            let on_disk = store.on_disk(&good, r.0, r.1);
            match read.get(&r) {
                Some(true) => {
                    known.insert(r);
                    continue;
                }
                Some(false) if on_disk => continue,
                _ => {}
            }
            if on_disk {
                there.push((r, true));
            } else if stuck.contains(&r) {
                last.push((r, false));
            } else {
                missing.push_back((r, false));
            }
        }
        // In: the regions needing no job (known refused, or read already). One on disk
        // counts once read, so the count moves while those are read too.
        let done = total - missing.len() - there.len() - last.len();
        missing.extend(there);
        missing.extend(last);
        Ok((vs, missing, known, done, total))
    })))
    .unwrap_or_else(|_| Err(panicked()));
    let mut dl = lock(&shared.download);
    dl.in_flight -= 1;
    if dl.run != run || dl.state != DownloadState::Running {
        return;
    }
    dl.planning = false;
    match planned {
        Ok((vs, todo, known, done, total)) => {
            (dl.versions, dl.todo, dl.refused, dl.done, dl.total) = (Some(vs), todo, known, done, total);
            if dl.todo.is_empty() {
                drop(dl);
                finish(shared, store, run);
            }
        }
        Err(e) => {
            log::warn!("map: the whole-map download can't begin: {e}");
            let offline = matches!(e, MapError::Offline(_));
            dl.restart(if offline { DownloadState::Offline } else { DownloadState::Idle });
            // Offline stays said until tapped again; otherwise what is on disk is shown.
            dl.count_due = !offline;
        }
    }
}

/// What a download job found of its region: the region or why not, whether its file is
/// saved, and whether requests are held back after it (an offline spell).
struct Got {
    found: Result<Found, MapError>,
    saved: bool,
    spell: bool,
}

/// Region `r` of the download's run `run` was looked for (`None`: the run was over
/// before): counted in (read, or refused by the good version); offline in a spell, put
/// back and the download stopped, the region planned last at the next tap; offline with
/// the network up (the server answered), tried again at the run's end, and left out after
/// its second failure; not saved (the disk full), put back and stopped. The last done
/// finishes the run.
fn downloaded(shared: &Shared, store: &Store, run: u32, r: Rx, on_disk: bool, got: Option<Got>) {
    let mut dl = lock(&shared.download);
    dl.in_flight -= 1;
    if dl.run == run {
        dl.reading_on_disk -= usize::from(on_disk);
    }
    let Some(Got { found, saved, spell }) = got.filter(|_| dl.run == run && dl.state == DownloadState::Running) else { return };
    if !saved {
        log::warn!("map: the whole-map download stopped: region {}_{} couldn't be saved", r.0, r.1);
        dl.todo.push_front((r, on_disk));
        dl.stop(DownloadState::SaveFailed);
        return;
    }
    let refused = match found {
        Ok(Found::Here { older: false, .. } | Found::Absent) => Some(false),
        Ok(Found::Here { older: true, .. }) | Err(MapError::Refused(_)) => {
            dl.refused.insert(r);
            Some(true)
        }
        Err(MapError::Offline(e)) if spell => {
            log::info!("map: the whole-map download stopped at region {}_{}: {e}", r.0, r.1);
            dl.stuck.insert(r);
            dl.todo.push_front((r, on_disk));
            dl.stop(DownloadState::Offline);
            return;
        }
        Err(MapError::Offline(e)) => {
            let failures = dl.failed.entry(r).or_default();
            *failures += 1;
            if *failures < 2 {
                log::info!("map: the whole-map download tries region {}_{} again later: {e}", r.0, r.1);
                dl.todo.push_back((r, on_disk));
                return;
            }
            log::warn!("map: the whole-map download leaves region {}_{} out: {e}", r.0, r.1);
            dl.left_out.insert(r);
            dl.stuck.insert(r);
            None
        }
    };
    // Kept on disk for a later plan, also after a restart, which then needn't read it again.
    let note = refused.zip(dl.versions.as_ref().and_then(|v| v.good.as_ref()).map(|g| g.cache_id));
    if !dl.left_out.contains(&r) {
        dl.done += 1;
    }
    let last = dl.todo.is_empty() && dl.in_flight == 0;
    drop(dl);
    if let Some((refused, id)) = note {
        store.note_read(id, r, refused);
    }
    if last {
        finish(shared, store, run);
    }
}

/// Every region of run `run` is in: what the good version doesn't use is deleted, and
/// the download is done.
fn finish(shared: &Shared, store: &Store, run: u32) {
    let (vs, refused) = {
        let mut dl = lock(&shared.download);
        let Some(vs) = dl.versions.clone().filter(|_| dl.run == run) else { return };
        // Regions left out: not whole, nothing deleted; what is on disk is counted.
        if !dl.left_out.is_empty() {
            log::warn!("map: the whole-map download ended without {} region(s)", dl.left_out.len());
            dl.restart(DownloadState::Idle);
            dl.count_due = true;
            return;
        }
        (vs, dl.refused.clone())
    };
    let dropped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| store.drop_old(&vs, &refused)))
        .unwrap_or_else(|_| Err(osrs_map::DropError::Disk("deleting the old map files panicked".into())));
    let mut dl = lock(&shared.download);
    if dl.run != run || dl.state != DownloadState::Running {
        return;
    }
    match (dropped, vs.good.as_ref()) {
        (Ok(true), Some(good)) => {
            dl.done = dl.total;
            dl.stuck.clear();
            dl.restart(DownloadState::Done(good.cache_id));
        }
        // Not done: a tap tries again (and the next prune finishes a clean-up recorded).
        (Err(e), _) => {
            log::warn!("map: finishing the whole-map download: {e}");
            let state = match e {
                DropError::Offline(_) => DownloadState::Offline,
                DropError::Disk(_) => DownloadState::SaveFailed,
            };
            dl.restart(state);
        }
        // A newer version adopted meanwhile, or not whole after all (a file deleted
        // since): planned again from version.txt and the disk, a few times at most.
        _ if dl.replans < MAX_REPLANS => {
            dl.replans += 1;
            dl.restart(DownloadState::Running);
        }
        _ => {
            log::warn!("map: the whole-map download never came out whole; stopped");
            dl.restart(DownloadState::Idle);
            dl.count_due = true;
        }
    }
}

/// How many times one tap's download is planned again when it doesn't come out whole.
const MAX_REPLANS: u8 = 3;

/// The chunks of `key` at `bucket` that `shown` (world tiles) touches.
fn chunks_in(key: TileKey, bucket: u16, shown: egui::Rect) -> Vec<ChunkKey> {
    let n = chunk_tiles(bucket);
    let per = (SIDE / usize::from(n)) as f32;
    let span = |lo: f32, hi: f32, base: u8| {
        let base = f32::from(base) * SIDE as f32;
        let a = ((lo - base) / f32::from(n)).floor().clamp(0.0, per);
        let b = ((hi - base) / f32::from(n)).ceil().clamp(a, per);
        (a as u8)..(b as u8)
    };
    let (xs, ys) = (span(shown.min.x, shown.max.x, key.rx), span(shown.min.y, shown.max.y, key.ry));
    xs.flat_map(|cx| ys.clone().map(move |cy| ChunkKey { floor: key.floor, rx: key.rx, ry: key.ry, bucket, cx, cy })).collect()
}

/// The world rect of chunk `k`, in tiles (y north).
fn chunk_rect(k: ChunkKey) -> egui::Rect {
    let n = f32::from(chunk_tiles(k.bucket));
    let side = SIDE as f32;
    let min = egui::pos2(f32::from(k.rx) * side + f32::from(k.cx) * n, f32::from(k.ry) * side + f32::from(k.cy) * n);
    egui::Rect::from_min_size(min, egui::vec2(n, n))
}

/// The part of chunk `c`'s picture `tex` that lies on chunk `k`.
fn piece(tex: &egui::TextureHandle, c: ChunkKey, k: ChunkKey) -> Piece {
    let whole = chunk_rect(c);
    let part = whole.intersect(chunk_rect(k));
    let (w, h) = (whole.width(), whole.height());
    // The texture's row 0 is north: v runs down from the chunk's north edge.
    let uv = egui::Rect::from_min_max(
        egui::pos2((part.min.x - whole.min.x) / w, (whole.max.y - part.max.y) / h),
        egui::pos2((part.max.x - whole.min.x) / w, (whole.max.y - part.min.y) / h),
    );
    Piece { tex: tex.clone(), world: part, uv }
}

/// The region `dx - 1` east and `dy - 1` north of `r`, if there is one.
fn neighbour(r: Rx, dx: usize, dy: usize) -> Option<Rx> {
    let x = u8::try_from(i32::from(r.0) + dx as i32 - 1).ok()?;
    let y = u8::try_from(i32::from(r.1) + dy as i32 - 1).ok()?;
    Some((x, y))
}

/// A draw worker's job: chunk `k` of its region, with the neighbours of the same version
/// kept and the symbols choice as it is now; `None` when the region itself is not kept
/// (any more).
fn draw_job(shared: &Shared, draw: Draw, k: ChunkKey) -> Option<Drawn> {
    // Read before the regions: `adopt` clears them under the versions' lock, so regions
    // read after an older generation are at worst newer (one drawing too many), never
    // older ones passed off as current.
    let generation = lock(&shared.versions).0;
    let symbols = shared.symbols.load(Ordering::SeqCst);
    let near: [[Option<Arc<Kept>>; 3]; 3] = {
        let regions = lock(&shared.regions);
        std::array::from_fn(|dx| std::array::from_fn(|dy| neighbour((k.rx, k.ry), dx, dy).and_then(|nb| regions.get(&nb).cloned())))
    };
    let centre = near[1][1].clone()?;
    let v = &centre.version;
    let n = i64::from(chunk_tiles(k.bucket));
    let (x0, y0) = (i64::from(k.cx) * n, i64::from(k.cy) * n);
    let side = SIDE as i64;
    // Whether what the chunk's drawing reads, from its west or south edge `before` tiles
    // back and from its east or north `after` on, reaches into column (or row) `d`.
    let [west, east, south, north] = chunk_reach(k.bucket, symbols);
    let reaches = |d: usize, lo: i64, before: i64, after: i64| match d {
        0 => lo < before,
        1 => true,
        _ => lo + n + after > side,
    };
    let mut regions: [[Option<&Region>; 3]; 3] = [[None; 3]; 3];
    let mut without = Vec::new();
    for dx in 0..3 {
        for dy in 0..3 {
            // A neighbour from another version (the previous one, say) is drawn as absent
            // and listed as missing; its arrival (of that other version) never redraws the
            // chunk.
            let same = near[dx][dy].as_ref().filter(|r| r.version.cache_id == v.cache_id);
            regions[dx][dy] = same.map(|r| &r.region);
            if same.is_none() && reaches(dx, x0, west, east) && reaches(dy, y0, south, north) {
                if let Some(nb) = neighbour((k.rx, k.ry), dx, dy).filter(|nb| v.has_region(nb.0, nb.1)) {
                    without.push(nb);
                }
            }
        }
    }
    let image = draw(&v.defs, &Area { regions }, k, symbols);
    let size = [image.width as usize, image.height as usize];
    Some(Drawn { image: egui::ColorImage::from_rgba_unmultiplied(size, &image.rgba), without, version: v.cache_id, older: centre.older, generation, symbols })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::icons::RETRY_AFTER;
    use crate::test_support::{wait_until, Gate};
    use osrs_map::testutil::{def_groups, fake_region, fake_region_files, locs, terrain, FakeFetch, FakeRegion};
    use osrs_map::{chunk_tiles, draw_chunk, region_id, Store, Tile};
    use std::path::PathBuf;
    use std::sync::Mutex;
    use std::time::Instant;

    fn tmp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("bankstander-drawn-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    /// A region whose ground is underlay 0 at one tile.
    fn plain(rx: u8, ry: u8) -> FakeRegion {
        fake_region(rx, ry, &[(0, 1, 1, Tile { underlay: Some(0), ..Tile::default() })], &[])
    }

    /// A region the decoder refuses: its terrain ends in two bytes past it.
    fn trailing(rx: u8, ry: u8) -> FakeRegion {
        let mut t = terrain(&[]);
        t.extend([0, 0]);
        fake_region_files(rx, ry, &t, &locs(&[]))
    }

    /// An in-memory OpenRS2 with cache 7 holding `regions`.
    fn cache_7(regions: &[FakeRegion]) -> Arc<FakeFetch> {
        let fetch = Arc::new(FakeFetch::new());
        fetch.add_cache(7, &def_groups(), regions);
        fetch
    }

    fn newest(id: Option<u32>) -> Newest {
        Arc::new(move || id)
    }

    fn key(rx: u8, ry: u8) -> TileKey {
        TileKey { floor: 0, rx, ry }
    }

    /// The world rect of tiles `x0..x1`, `y0..y1` of region (`rx`, `ry`).
    fn tiles(rx: u8, ry: u8, x0: f32, y0: f32, x1: f32, y1: f32) -> egui::Rect {
        let (bx, by) = (f32::from(rx) * 64.0, f32::from(ry) * 64.0);
        egui::Rect::from_min_max(egui::pos2(bx + x0, by + y0), egui::pos2(bx + x1, by + y1))
    }

    fn whole(rx: u8, ry: u8) -> egui::Rect {
        tiles(rx, ry, 0.0, 0.0, 64.0, 64.0)
    }

    fn next_frame(ctx: &egui::Context) {
        let _ = crate::test_support::run_ui(ctx, Default::default(), |_| {});
    }

    fn pieces(s: &RegionState) -> Option<&[Piece]> {
        match s {
            RegionState::Ready(p) => Some(p),
            _ => None,
        }
    }

    fn name(s: &RegionState) -> &'static str {
        match s {
            RegionState::Ready(_) => "Ready",
            RegionState::Loading => "Loading",
            RegionState::NoPicture => "NoPicture",
            RegionState::Offline => "Offline",
        }
    }

    /// Frames of the map showing `shown` of `k` at `ppt`, until nothing is loading; the
    /// last frame's state.
    fn show(m: &mut DrawnMap, ctx: &egui::Context, k: TileKey, ppt: f32, shown: egui::Rect) -> RegionState {
        let mut state = RegionState::Loading;
        wait_until("the drawn map still busy", || {
            next_frame(ctx);
            state = m.get(ctx, k, ppt, shown);
            !m.busy()
        });
        state
    }

    /// The chunk at `bucket` whose south-west tile is `x`, `y` of region 50_50.
    fn chunk(bucket: u16, x: u8, y: u8) -> ChunkKey {
        let n = chunk_tiles(bucket);
        ChunkKey { floor: 0, rx: 50, ry: 50, bucket, cx: x / n, cy: y / n }
    }

    /// Building one starts nothing: no thread, no request, no prune.
    #[test]
    fn nothing_runs_until_a_region_is_asked_for() {
        let dir = tmp_dir("idle");
        let fetch = cache_7(&[plain(50, 50)]);
        let mut m = DrawnMap::new(&dir, fetch.clone(), Arc::new(|| -> Option<u32> { panic!("asked for the newest cache") }));
        let ctx = egui::Context::default();
        m.collect(&ctx);
        m.newest_known(9);
        assert!(m.running.is_none() && !m.busy() && !m.older());
        assert!(!dir.exists(), "nothing written or pruned");
        assert_eq!(fetch.requests(), 0);
    }

    #[test]
    fn region_is_drawn_in_pieces_covering_what_is_shown() {
        let dir = tmp_dir("pieces");
        let mut m = DrawnMap::new(&dir, cache_7(&[plain(50, 50)]), newest(Some(7)));
        let ctx = egui::Context::default();
        let shown = tiles(50, 50, 10.0, 20.0, 29.0, 31.0);
        let state = show(&mut m, &ctx, key(50, 50), 126.0, shown);
        let p = pieces(&state).unwrap_or_else(|| panic!("{}", name(&state)));
        // Bucket 128: chunks of 4 tiles, 512 px; x 8..32, y 20..32.
        let mut mins: Vec<(i32, i32)> = p.iter().map(|p| (p.world.min.x as i32, p.world.min.y as i32)).collect();
        mins.sort();
        let mut want = Vec::new();
        for x in (8..32).step_by(4) {
            for y in (20..32).step_by(4) {
                want.push((3200 + x, 3200 + y));
            }
        }
        assert_eq!(mins, want);
        for p in p {
            assert_eq!((p.world.width(), p.world.height()), (4.0, 4.0));
            assert_eq!(p.tex.resolution(), [512, 512]);
            assert_eq!(p.uv, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Zoomed far out on a phone (2.625 px a point): 0.38 pt a tile (just under 1 px) is
    /// drawn at 1 px a tile, 0.4 and 0.7 pt (1.05 and 1.84 px) at 2; a chunk is the whole
    /// region, 64 and 128 px.
    #[test]
    fn far_zoom_uses_the_small_buckets() {
        let ppp = 2.625;
        assert_eq!((bucket_for(0.38 * ppp), bucket_for(0.4 * ppp), bucket_for(0.7 * ppp)), (1, 2, 2));
        let dir = tmp_dir("far");
        let mut m = DrawnMap::new(&dir, cache_7(&[plain(50, 50)]), newest(Some(7)));
        let ctx = egui::Context::default();
        for (ppt, side) in [(0.38, 64), (0.7, 128)] {
            let state = show(&mut m, &ctx, key(50, 50), ppt * ppp, whole(50, 50));
            let p = pieces(&state).unwrap_or_else(|| panic!("{}", name(&state)));
            assert_eq!(p.len(), 1, "{ppt}: one chunk, the region");
            assert_eq!((p[0].tex.resolution(), p[0].world), ([side, side], whole(50, 50)), "{ppt}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Group requests of a [`FakeFetch`], the one for `group` waiting at `gate`.
    struct GatedGroup {
        inner: Arc<FakeFetch>,
        gate: &'static Gate,
        group: u32,
    }

    impl osrs_map::Fetch for GatedGroup {
        fn reference_table(&self, cache: u32, index: u32) -> Result<Vec<u8>, osrs_js5::Js5Error> {
            self.inner.reference_table(cache, index)
        }
        fn group(&self, cache: u32, index: u32, g: &osrs_js5::GroupInfo) -> Result<Vec<u8>, osrs_js5::Js5Error> {
            if index == 5 && g.id == self.group {
                self.gate.pass();
            }
            self.inner.group(cache, index, g)
        }
    }

    /// Review focus 1: a chunk drawn before its east neighbour arrived is drawn again
    /// when it does, its old picture shown meanwhile; a chunk far from that edge is not.
    #[test]
    fn neighbour_arrival_redraws_edge_chunk() {
        static GATE: Gate = Gate::new();
        static DRAWN: Mutex<Vec<ChunkKey>> = Mutex::new(Vec::new());
        fn counted(defs: &Defs, area: &Area, k: ChunkKey, symbols: bool) -> Image {
            DRAWN.lock().unwrap().push(k);
            draw_chunk(defs, area, k, symbols)
        }
        let draws = |k: ChunkKey| DRAWN.lock().unwrap().iter().filter(|&&d| d == k).count();
        let dir = tmp_dir("neighbour");
        let fetch = Arc::new(GatedGroup { inner: cache_7(&[plain(50, 50), plain(51, 50)]), gate: &GATE, group: region_id(51, 50) });
        let mut m = DrawnMap::with(&dir, fetch, newest(Some(7)), FETCH_WORKERS, counted);
        let ctx = egui::Context::default();
        let (edge, far) = (chunk(128, 60, 28), chunk(128, 40, 28));
        let shown = tiles(50, 50, 40.0, 28.0, 64.0, 32.0);
        wait_until("drawn without the east neighbour", || {
            next_frame(&ctx);
            let s = m.get(&ctx, key(50, 50), 128.0, shown);
            pieces(&s).is_some_and(|p| p.len() == 6) && m.neighbour_pending((51, 50))
        });
        assert_eq!((draws(edge), draws(far)), (1, 1));
        GATE.open();
        wait_until("the edge drawn again", || {
            next_frame(&ctx);
            let s = m.get(&ctx, key(50, 50), 128.0, shown);
            assert_eq!(pieces(&s).map(<[Piece]>::len), Some(6), "the old pictures stay until the new are in");
            !m.busy() && draws(edge) == 2
        });
        assert_eq!(draws(far), 1, "far from the edge: not drawn again");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A map scene's sprite can stand any number of tiles north of its loc (its offset_y),
    /// so with symbols on a chunk far from the region's south edge waits for the south
    /// neighbour too, and is drawn again when it arrives.
    #[test]
    fn south_neighbour_arrival_redraws_chunk_far_north() {
        static GATE: Gate = Gate::new();
        static DRAWN: Mutex<Vec<ChunkKey>> = Mutex::new(Vec::new());
        fn counted(defs: &Defs, area: &Area, k: ChunkKey, symbols: bool) -> Image {
            DRAWN.lock().unwrap().push(k);
            draw_chunk(defs, area, k, symbols)
        }
        let draws = |k: ChunkKey| DRAWN.lock().unwrap().iter().filter(|&&d| d == k).count();
        let dir = tmp_dir("south-neighbour");
        let fetch = Arc::new(GatedGroup { inner: cache_7(&[plain(50, 50), plain(50, 49)]), gate: &GATE, group: region_id(50, 49) });
        let mut m = DrawnMap::with(&dir, fetch, newest(Some(7)), FETCH_WORKERS, counted);
        let ctx = egui::Context::default();
        let far = chunk(128, 20, 40);
        let shown = tiles(50, 50, 20.0, 40.0, 24.0, 44.0);
        wait_until("drawn without the south neighbour", || {
            next_frame(&ctx);
            let s = m.get(&ctx, key(50, 50), 128.0, shown);
            pieces(&s).is_some_and(|p| p.len() == 1) && m.neighbour_pending((50, 49))
        });
        assert_eq!(draws(far), 1);
        GATE.open();
        wait_until("drawn again", || {
            next_frame(&ctx);
            let _ = m.get(&ctx, key(50, 50), 128.0, shown);
            !m.busy() && draws(far) == 2
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Review focus 4: zoomed in past a bucket, the chunk drawn at the old bucket is shown
    /// (the part of it in view) until the new ones are in; never "loading".
    #[test]
    fn zoom_change_keeps_old_bucket_until_new_ready() {
        static GATE: Gate = Gate::new();
        fn gated(defs: &Defs, area: &Area, k: ChunkKey, symbols: bool) -> Image {
            if k.bucket == 128 {
                GATE.pass();
            }
            draw_chunk(defs, area, k, symbols)
        }
        let dir = tmp_dir("zoom");
        let mut m = DrawnMap::with(&dir, cache_7(&[plain(50, 50)]), newest(Some(7)), FETCH_WORKERS, gated);
        let ctx = egui::Context::default();
        let state = show(&mut m, &ctx, key(50, 50), 16.0, tiles(50, 50, 0.0, 0.0, 32.0, 32.0));
        assert_eq!(pieces(&state).map(<[Piece]>::len), Some(1));
        let shown = tiles(50, 50, 8.0, 8.0, 16.0, 16.0);
        for _ in 0..10 {
            next_frame(&ctx);
            let s = m.get(&ctx, key(50, 50), 128.0, shown);
            let p = pieces(&s).unwrap_or_else(|| panic!("{} while the new bucket is drawn", name(&s)));
            for p in p {
                assert_eq!(p.tex.resolution(), [512, 512], "the bucket-16 chunk");
                assert_eq!((p.world.width(), p.world.height()), (4.0, 4.0), "cropped to a new chunk");
                // Tile 8..12 of the 32-tile chunk: a quarter in; row 0 north.
                assert!(p.uv.width() == 0.125 && p.uv.height() == 0.125, "{:?}", p.uv);
            }
            assert_eq!(p.len(), 4);
        }
        // The chunk with tiles 8..12 east and 12..16 north is a quarter in from the west
        // and three eighths down from the north edge.
        let s = m.get(&ctx, key(50, 50), 128.0, shown);
        let p = pieces(&s).unwrap().iter().find(|p| p.world.min == egui::pos2(3208.0, 3212.0)).unwrap();
        assert_eq!(p.uv, egui::Rect::from_min_max(egui::pos2(0.25, 0.5), egui::pos2(0.375, 0.625)));
        GATE.open();
        wait_until("the new bucket drawn", || {
            next_frame(&ctx);
            let s = m.get(&ctx, key(50, 50), 128.0, shown);
            let p = pieces(&s).unwrap_or_else(|| panic!("{}", name(&s)));
            p.len() == 4 && p.iter().all(|p| p.uv.width() == 1.0)
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Review focus 3: offline with a good version and the region on disk, the map draws
    /// with no request and no strip.
    #[test]
    fn offline_with_cache_draws_without_asking() {
        let dir = tmp_dir("offline-cached");
        let mut first = DrawnMap::new(&dir, cache_7(&[plain(50, 50)]), newest(Some(7)));
        let ctx = egui::Context::default();
        assert!(pieces(&show(&mut first, &ctx, key(50, 50), 8.0, whole(50, 50))).is_some());
        drop(first);
        let mut m = DrawnMap::new(&dir, no_network(), newest(None));
        let ctx = egui::Context::default();
        let state = show(&mut m, &ctx, key(50, 50), 8.0, whole(50, 50));
        assert!(pieces(&state).is_some_and(|p| !p.is_empty()), "{}", name(&state));
        assert!(!m.older());
        assert!(m.backoff.spell.lock().unwrap().failed_at.is_none(), "no request made (each would have failed)");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Review focus 5: a region not in index 5, or one that doesn't decode, has no
    /// picture, and is not asked for again this run.
    #[test]
    fn absent_and_refused_regions_are_no_picture() {
        let dir = tmp_dir("absent");
        let fetch = cache_7(&[plain(50, 50), trailing(52, 50)]);
        let mut m = DrawnMap::new(&dir, fetch.clone(), newest(Some(7)));
        let ctx = egui::Context::default();
        for (rx, ry) in [(10, 10), (52, 50)] {
            let state = show(&mut m, &ctx, key(rx, ry), 8.0, whole(rx, ry));
            assert!(matches!(state, RegionState::NoPicture), "{rx}_{ry}: {}", name(&state));
        }
        let before = fetch.requests();
        for _ in 0..3 {
            next_frame(&ctx);
            for (rx, ry) in [(10, 10), (52, 50)] {
                assert!(matches!(m.get(&ctx, key(rx, ry), 8.0, whole(rx, ry)), RegionState::NoPicture));
            }
            assert!(!m.busy(), "not asked again");
        }
        assert_eq!(fetch.requests(), before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The housekeeping (taking in what the workers sent, uploading, letting go) runs once
    /// a frame, not once for each region shown (up to 98 a frame zoomed out on a phone).
    #[test]
    fn housekeeping_runs_once_a_frame() {
        let dir = tmp_dir("once-a-frame");
        let mut m = DrawnMap::new(&dir, cache_7(&[plain(50, 50), plain(51, 50), plain(52, 50)]), newest(Some(7)));
        let ctx = egui::Context::default();
        for _ in 0..2 {
            next_frame(&ctx);
            let before = m.collects;
            for rx in 50..53 {
                m.get(&ctx, key(rx, 50), 4.0, whole(rx, 50));
            }
            assert_eq!(m.collects - before, 1, "three regions shown, one housekeeping");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn uploads_at_most_four_per_frame() {
        let dir = tmp_dir("uploads");
        let mut m = DrawnMap::new(&dir, cache_7(&[plain(50, 50)]), newest(Some(7)));
        let ctx = egui::Context::default();
        // Bucket 128: 5 × 2 chunks.
        let shown = tiles(50, 50, 0.0, 0.0, 20.0, 8.0);
        wait_until("the region read", || {
            next_frame(&ctx);
            m.get(&ctx, key(50, 50), 128.0, shown);
            m.region_loaded((50, 50))
        });
        next_frame(&ctx);
        m.get(&ctx, key(50, 50), 128.0, shown);
        wait_until("all ten drawn", || {
            m.receive();
            m.waiting_uploads() == 10
        });
        next_frame(&ctx);
        let count = |m: &mut DrawnMap| pieces(&m.get(&ctx, key(50, 50), 128.0, shown)).map_or(0, <[Piece]>::len);
        assert_eq!(count(&mut m), 4, "one frame: four uploaded");
        assert_eq!(count(&mut m), 4, "the same frame: no more");
        next_frame(&ctx);
        assert_eq!(count(&mut m), 8);
        next_frame(&ctx);
        assert_eq!(count(&mut m), 10);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// More than `MAX_TEXTURE_BYTES` of chunks shown are all kept; once fewer are shown,
    /// the bytes come back under it, those shown kept.
    #[test]
    fn texture_cap_keeps_those_drawn() {
        fn blank(_: &Defs, _: &Area, k: ChunkKey, _: bool) -> Image {
            let side = u32::from(chunk_tiles(k.bucket)) * u32::from(k.bucket);
            Image { width: side, height: side, rgba: vec![255; (side * side * 4) as usize] }
        }
        let dir = tmp_dir("cap");
        let mut m = DrawnMap::with(&dir, cache_7(&[plain(50, 50)]), newest(Some(7)), FETCH_WORKERS, blank);
        let ctx = egui::Context::default();
        // 9 × 8 chunks of 1 MiB.
        let many = tiles(50, 50, 0.0, 0.0, 36.0, 32.0);
        assert_eq!(pieces(&show(&mut m, &ctx, key(50, 50), 128.0, many)).map(<[Piece]>::len), Some(72));
        for _ in 0..3 {
            next_frame(&ctx);
            assert_eq!(pieces(&m.get(&ctx, key(50, 50), 128.0, many)).map(<[Piece]>::len), Some(72), "all kept while shown");
        }
        assert!(m.texture_bytes() > MAX_TEXTURE_BYTES);
        let few = tiles(50, 50, 0.0, 0.0, 4.0, 12.0);
        for _ in 0..3 {
            next_frame(&ctx);
            assert_eq!(pieces(&m.get(&ctx, key(50, 50), 128.0, few)).map(<[Piece]>::len), Some(3));
        }
        assert!(m.texture_bytes() <= MAX_TEXTURE_BYTES, "back under the cap: {}", m.texture_bytes());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Frames with the map not drawn (another screen, or the list on a phone): what was
    /// queued for it is dropped unrun, what is in flight is taken in when done, and the
    /// textures and regions go down to the off-screen budgets, the last view's kept, so
    /// coming back to it draws at once.
    #[test]
    fn off_screen_drops_queued_work_and_trims_to_a_small_budget() {
        static GATE: Gate = Gate::new();
        fn blank(_: &Defs, _: &Area, k: ChunkKey, _: bool) -> Image {
            let side = u32::from(chunk_tiles(k.bucket)) * u32::from(k.bucket);
            Image { width: side, height: side, rgba: vec![255; (side * side * 4) as usize] }
        }
        let dir = tmp_dir("off-screen");
        let inner = cache_7(&(20..60).map(|rx| plain(rx, 50)).collect::<Vec<_>>());
        Store::new(&dir, inner.clone()).versions(Some(7)).unwrap();
        let fetch = Arc::new(GatedGroup { inner: inner.clone(), gate: &GATE, group: region_id(57, 50) });
        let mut m = DrawnMap::with(&dir, fetch, newest(Some(7)), 1, blank);
        let ctx = egui::Context::default();
        // 30 regions decoded, then 72 chunks of 1 MiB shown, then 3 of them.
        let far: Vec<TileKey> = (20..50).map(|rx| key(rx, 50)).collect();
        wait_until("30 regions in", || {
            next_frame(&ctx);
            for &k in &far {
                m.get(&ctx, k, 1.0, whole(k.rx, k.ry));
            }
            !m.busy()
        });
        assert!(m.regions_kept() >= 30);
        assert_eq!(pieces(&show(&mut m, &ctx, key(50, 50), 128.0, tiles(50, 50, 0.0, 0.0, 36.0, 32.0))).map(<[Piece]>::len), Some(72));
        let few = tiles(50, 50, 0.0, 0.0, 4.0, 12.0);
        assert_eq!(pieces(&show(&mut m, &ctx, key(50, 50), 128.0, few)).map(<[Piece]>::len), Some(3));
        // 57_50 held at the gate with the one worker; 58_50 and 59_50 queued behind it.
        next_frame(&ctx);
        for rx in 57..60 {
            m.get(&ctx, key(rx, 50), 4.0, whole(rx, 50));
        }
        wait_until("57_50 at the gate", || GATE.reached());
        let base = inner.requests_to(5);
        // The map is left.
        next_frame(&ctx);
        m.off_screen(&ctx, false);
        assert!(m.texture_bytes() <= OFF_SCREEN_TEXTURE_BYTES, "textures trimmed: {}", m.texture_bytes());
        assert!(m.regions_kept() <= OFF_SCREEN_REGIONS, "regions trimmed: {}", m.regions_kept());
        GATE.open();
        wait_until("57_50 taken in off screen", || {
            next_frame(&ctx);
            m.off_screen(&ctx, false);
            !m.busy()
        });
        // (57_50 reaches the fake server once let through the gate.)
        assert_eq!(inner.requests_to(5) - base, 1, "57_50 only: 58_50 and 59_50 dropped unasked");
        // Back: the last view draws at once, from what was kept.
        next_frame(&ctx);
        let state = m.get(&ctx, key(50, 50), 128.0, few);
        assert_eq!(pieces(&state).map(<[Piece]>::len), Some(3), "{}", name(&state));
        assert!(!m.busy(), "nothing to fetch or draw for it");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Gone away (the app to the background on a phone), the map is trimmed even in a
    /// frame it was drawn in; once: drawn again while still away, it is not trimmed again
    /// (no drawing and letting go frame after frame).
    #[test]
    fn away_trims_even_a_shown_map() {
        fn blank(_: &Defs, _: &Area, k: ChunkKey, _: bool) -> Image {
            let side = u32::from(chunk_tiles(k.bucket)) * u32::from(k.bucket);
            Image { width: side, height: side, rgba: vec![255; (side * side * 4) as usize] }
        }
        let dir = tmp_dir("away");
        let mut m = DrawnMap::with(&dir, cache_7(&[plain(50, 50)]), newest(Some(7)), FETCH_WORKERS, blank);
        let ctx = egui::Context::default();
        let many = tiles(50, 50, 0.0, 0.0, 36.0, 32.0);
        assert_eq!(pieces(&show(&mut m, &ctx, key(50, 50), 128.0, many)).map(<[Piece]>::len), Some(72));
        m.off_screen(&ctx, false);
        assert!(m.texture_bytes() > MAX_TEXTURE_BYTES, "shown this frame: all kept");
        m.off_screen(&ctx, true);
        assert!(m.texture_bytes() <= OFF_SCREEN_TEXTURE_BYTES, "away: trimmed ({})", m.texture_bytes());
        assert_eq!(pieces(&show(&mut m, &ctx, key(50, 50), 128.0, many)).map(<[Piece]>::len), Some(72));
        m.off_screen(&ctx, true);
        assert!(m.texture_bytes() > MAX_TEXTURE_BYTES, "still away, drawn again: kept");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Off screen the whole-map download goes on to the end, every region counted: none
    /// of its jobs is the map's, and it counts from disk, not from the regions kept.
    #[test]
    fn the_download_runs_to_the_end_off_screen() {
        let dir = tmp_dir("download-off-screen");
        let fetch = seven_regions();
        Store::new(&dir, fetch.clone()).versions(Some(7)).unwrap();
        let mut m = DrawnMap::new(&dir, fetch, newest(Some(7)));
        let ctx = egui::Context::default();
        assert!(pieces(&show(&mut m, &ctx, key(50, 50), 4.0, whole(50, 50))).is_some());
        m.download_all(&ctx);
        let mut p = (0, 0, DownloadState::Running);
        wait_until("the download done off screen", || {
            next_frame(&ctx);
            m.off_screen(&ctx, false);
            p = m.download_progress(&ctx);
            p.2 != DownloadState::Running
        });
        assert_eq!(p, (7, 7, DownloadState::Done(7)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn older_when_newest_refused_or_region_from_previous() {
        // Cache 8's overlays don't decode (an opcode this app doesn't know).
        let dir = tmp_dir("older-refused");
        let fetch = cache_7(&[plain(50, 50)]);
        Store::new(&dir, fetch.clone()).versions(Some(7)).unwrap();
        let mut odd = def_groups();
        odd.config.groups[1].files = vec![0];
        odd.overlays = vec![9, 0];
        fetch.add_cache(8, &odd, &[plain(50, 50)]);
        let mut m = DrawnMap::new(&dir, fetch, newest(Some(8)));
        let ctx = egui::Context::default();
        assert!(pieces(&show(&mut m, &ctx, key(50, 50), 8.0, whole(50, 50))).is_some());
        assert!(m.older(), "the newest refused");

        // Cache 8 refuses 50_50, which comes from 7; 51_50 is cache 8's own.
        let dir2 = tmp_dir("older-previous");
        let fetch = cache_7(&[plain(50, 50), plain(51, 50)]);
        Store::new(&dir2, fetch.clone()).versions(Some(7)).unwrap();
        fetch.add_cache(8, &def_groups(), &[trailing(50, 50), plain(51, 50)]);
        let mut m = DrawnMap::new(&dir2, fetch, newest(Some(8)));
        assert!(pieces(&show(&mut m, &ctx, key(50, 50), 8.0, whole(50, 50))).is_some());
        assert!(m.older(), "a region shown from the previous version");
        assert!(pieces(&show(&mut m, &ctx, key(51, 50), 8.0, whole(51, 50))).is_some());
        assert!(!m.older(), "none shown from the previous version this frame");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&dir2);
    }

    /// Offline, the workers don't keep asking: after a failure no region is fetched for
    /// 30 s, then one; when it gets through, the rest are asked for at once. Regions on
    /// disk are read meanwhile.
    #[test]
    fn offline_backoff_asks_one_then_resumes() {
        let dir = tmp_dir("backoff");
        let regions: Vec<FakeRegion> = (50..56).map(|rx| plain(rx, 50)).collect();
        let fetch = cache_7(&regions);
        Store::new(&dir, fetch.clone()).versions(Some(7)).unwrap(); // 50_50 on disk
        fetch.set_offline_to(5, true);
        let mut m = DrawnMap::with(&dir, fetch.clone(), newest(Some(7)), 1, draw_chunk);
        let ctx = egui::Context::default();
        let keys: Vec<TileKey> = (51..56).map(|rx| key(rx, 50)).collect();
        let ask_all = |m: &mut DrawnMap| {
            wait_until("regions still loading", || {
                next_frame(&ctx);
                for &k in &keys {
                    m.get(&ctx, k, 4.0, whole(k.rx, k.ry));
                }
                !m.busy()
            });
        };
        let states = |m: &mut DrawnMap| -> Vec<&'static str> { keys.iter().map(|&k| name(&m.get(&ctx, k, 4.0, whole(k.rx, k.ry)))).collect() };
        // 30 s on, for the spell and for each region.
        let later = |m: &mut DrawnMap| {
            m.backoff.backdate(RETRY_AFTER);
            for at in m.offline.values_mut() {
                *at = Instant::now() - RETRY_AFTER;
            }
        };
        let base = fetch.requests_to(5);
        ask_all(&mut m);
        assert_eq!(fetch.requests_to(5) - base, 1, "one failure, the others held back");
        assert_eq!(states(&mut m), ["Offline"; 5]);
        // Read from disk though the backoff holds requests.
        assert!(pieces(&show(&mut m, &ctx, key(50, 50), 4.0, whole(50, 50))).is_some());
        later(&mut m);
        ask_all(&mut m);
        assert_eq!(fetch.requests_to(5) - base, 2, "30 s on, one region is tried");
        assert_eq!(states(&mut m), ["Offline"; 5]);
        // Back online: the one tried gets through, then the rest.
        fetch.set_offline_to(5, false);
        later(&mut m);
        ask_all(&mut m);
        ask_all(&mut m);
        assert_eq!(states(&mut m), ["Ready"; 5], "all fetched once back online");
        assert_eq!(fetch.requests_to(5) - base, 2 + keys.len());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The first request for region 51_50 hangs on a connection to the network left behind
    /// (Wi-Fi to mobile data and back) until the test lets it go, then fails as a timeout
    /// does.
    struct OldNetwork {
        inner: Arc<FakeFetch>,
    }

    static OLD_NETWORK_HELD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
    static OLD_NETWORK_STARTED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    impl osrs_map::Fetch for OldNetwork {
        fn reference_table(&self, cache: u32, index: u32) -> Result<Vec<u8>, osrs_js5::Js5Error> {
            self.inner.reference_table(cache, index)
        }
        fn group(&self, cache: u32, index: u32, g: &osrs_js5::GroupInfo) -> Result<Vec<u8>, osrs_js5::Js5Error> {
            // The first request for it only: asked again, it goes out on the new network.
            if index == 5 && g.id == region_id(51, 50) && OLD_NETWORK_STARTED.fetch_add(1, Ordering::SeqCst) == 0 {
                let deadline = Instant::now() + std::time::Duration::from_secs(60);
                while OLD_NETWORK_HELD.load(Ordering::SeqCst) && Instant::now() < deadline {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                return Err(osrs_js5::Js5Error::Http("timed out reading (old network)".into()));
            }
            self.inner.group(cache, index, g)
        }
    }

    /// The phone's case: offline, then the network changes back while the one request
    /// let out to try (51_50) hangs on a connection to the old network. Once the wait
    /// is over again the map asks anew rather than waiting on that request, and gets
    /// through; when the old request finally fails, that is no new offline spell.
    #[test]
    fn a_request_hanging_on_the_old_network_does_not_keep_the_map_offline() {
        let dir = tmp_dir("old-network");
        let fetch = cache_7(&(50..56).map(|rx| plain(rx, 50)).collect::<Vec<_>>());
        Store::new(&dir, fetch.clone()).versions(Some(7)).unwrap();
        fetch.set_offline_to(5, true);
        let mut m = DrawnMap::with(&dir, Arc::new(OldNetwork { inner: fetch.clone() }), newest(Some(7)), 2, draw_chunk);
        let ctx = egui::Context::default();
        let later = |m: &mut DrawnMap| {
            m.backoff.backdate(RETRY_AFTER);
            for at in m.offline.values_mut() {
                *at -= RETRY_AFTER;
            }
        };
        // Offline: 52_50 fails and starts a spell.
        assert!(matches!(show(&mut m, &ctx, key(52, 50), 4.0, whole(52, 50)), RegionState::Offline));
        // 30 s on, 51_50 is the one tried, and hangs.
        later(&mut m);
        wait_until("51_50 tried", || {
            next_frame(&ctx);
            m.get(&ctx, key(51, 50), 4.0, whole(51, 50));
            OLD_NETWORK_STARTED.load(Ordering::SeqCst) >= 1
        });
        // The network is back; 30 s more pass with that request still out.
        fetch.set_offline_to(5, false);
        later(&mut m);
        let keys: Vec<TileKey> = (52..56).map(|rx| key(rx, 50)).collect();
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        loop {
            next_frame(&ctx);
            let ready = keys.iter().filter(|&&k| pieces(&m.get(&ctx, k, 4.0, whole(k.rx, k.ry))).is_some()).count();
            if ready == keys.len() {
                break;
            }
            assert!(Instant::now() < deadline, "only {ready} of {} regions in while the old request hangs", keys.len());
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        // The old request fails at last: no new spell, and a region asked now is fetched.
        OLD_NETWORK_HELD.store(false, Ordering::SeqCst);
        wait_until("51_50's old request ended", || {
            next_frame(&ctx);
            for &k in &keys {
                m.get(&ctx, k, 4.0, whole(k.rx, k.ry));
            }
            !m.neighbour_pending((51, 50))
        });
        assert!(m.backoff.spell.lock().unwrap().failed_at.is_none(), "a failure from before the network came back starts no spell");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The version of each chunk of `key` at `bucket` kept, and whether it is to be drawn
    /// again.
    fn chunk_versions(m: &DrawnMap, bucket: u16) -> Vec<(u32, bool)> {
        m.chunks.iter().filter(|(k, _)| k.bucket == bucket).map(|(_, c)| (c.version, c.stale)).collect()
    }

    /// A newer cache the menus learnt of is adopted in the background: the regions are
    /// drawn again from it, the old pictures shown until then (never "loading"), and the
    /// regions remembered as without a picture are asked for again.
    #[test]
    fn newest_known_redraws_from_the_new_version() {
        let dir = tmp_dir("newest-known");
        let fetch = cache_7(&[plain(50, 50), trailing(52, 50)]);
        let mut m = DrawnMap::new(&dir, fetch.clone(), newest(Some(7)));
        let ctx = egui::Context::default();
        assert!(pieces(&show(&mut m, &ctx, key(50, 50), 4.0, whole(50, 50))).is_some());
        assert!(matches!(show(&mut m, &ctx, key(52, 50), 4.0, whole(52, 50)), RegionState::NoPicture));
        assert_eq!(chunk_versions(&m, 4), [(7, false)]);
        let mut changed = plain(50, 50);
        changed.data = fake_region(50, 50, &[(0, 2, 2, Tile { underlay: Some(1), ..Tile::default() })], &[]).data;
        fetch.add_cache(8, &def_groups(), &[changed, plain(52, 50)]);
        m.newest_known(8);
        wait_until("drawn again from cache 8", || {
            next_frame(&ctx);
            let s = m.get(&ctx, key(50, 50), 4.0, whole(50, 50));
            assert!(pieces(&s).is_some_and(|p| p.len() == 1), "{} while cache 8 is adopted", name(&s));
            !m.busy() && chunk_versions(&m, 4) == [(8, false)]
        });
        assert_eq!(m.versions.as_ref().and_then(|v| v.good.as_ref()).map(|g| g.cache_id), Some(8));
        let state = show(&mut m, &ctx, key(52, 50), 4.0, whole(52, 50));
        assert!(pieces(&state).is_some(), "52_50, refused in 7, asked for again: {}", name(&state));
        assert!(!m.older());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A chunk being drawn from the old versions when a newer one is adopted is not kept
    /// as final: it is drawn again from the new one.
    #[test]
    fn chunk_drawn_across_a_version_change_is_drawn_again() {
        static GATE: Gate = Gate::new();
        static HOLD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
        static STARTED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        fn held(defs: &Defs, area: &Area, k: ChunkKey, symbols: bool) -> Image {
            if HOLD.load(std::sync::atomic::Ordering::SeqCst) {
                STARTED.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                GATE.pass();
            }
            draw_chunk(defs, area, k, symbols)
        }
        // Cache 8 refuses 50_50, so it is drawn from 7 (older); cache 9 draws it itself.
        let dir = tmp_dir("version-race");
        let fetch = cache_7(&[plain(50, 50)]);
        Store::new(&dir, fetch.clone()).versions(Some(7)).unwrap();
        fetch.add_cache(8, &def_groups(), &[trailing(50, 50)]);
        let mut m = DrawnMap::with(&dir, fetch.clone(), newest(Some(8)), FETCH_WORKERS, held);
        let ctx = egui::Context::default();
        wait_until("the chunk being drawn from cache 7", || {
            next_frame(&ctx);
            m.get(&ctx, key(50, 50), 4.0, whole(50, 50));
            STARTED.load(std::sync::atomic::Ordering::SeqCst) == 1
        });
        fetch.add_cache(9, &def_groups(), &[plain(50, 50)]);
        m.newest_known(9);
        wait_until("cache 9 adopted", || {
            next_frame(&ctx);
            m.get(&ctx, key(50, 50), 4.0, whole(50, 50));
            m.versions.as_ref().and_then(|v| v.good.as_ref()).is_some_and(|g| g.cache_id == 9) && m.region_loaded((50, 50))
        });
        HOLD.store(false, std::sync::atomic::Ordering::SeqCst);
        GATE.open();
        wait_until("drawn again from cache 9", || {
            next_frame(&ctx);
            m.get(&ctx, key(50, 50), 4.0, whole(50, 50));
            !m.busy() && chunk_versions(&m, 4) == [(9, false)]
        });
        assert!(!m.older(), "the picture is cache 9's own");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The symbols choice of each chunk at `bucket` kept, and whether it is to be drawn
    /// again.
    fn chunk_symbols(m: &DrawnMap, bucket: u16) -> Vec<(bool, bool)> {
        m.chunks.iter().filter(|(k, _)| k.bucket == bucket).map(|(_, c)| (c.symbols, c.stale)).collect()
    }

    /// With symbols by default. Switching them off (and on again) draws the chunks shown
    /// again with the new choice, the old pictures shown until the new are in (never
    /// "loading").
    #[test]
    fn symbols_switch_redraws_shown_chunks_keeping_the_old_picture() {
        static GATE: Gate = Gate::new();
        fn gated(defs: &Defs, area: &Area, k: ChunkKey, symbols: bool) -> Image {
            if !symbols {
                GATE.pass();
            }
            draw_chunk(defs, area, k, symbols)
        }
        let dir = tmp_dir("symbols");
        let mut m = DrawnMap::with(&dir, cache_7(&[plain(50, 50)]), newest(Some(7)), FETCH_WORKERS, gated);
        let ctx = egui::Context::default();
        let shown = tiles(50, 50, 0.0, 0.0, 64.0, 32.0);
        assert_eq!(pieces(&show(&mut m, &ctx, key(50, 50), 16.0, shown)).map(<[Piece]>::len), Some(2));
        assert_eq!(chunk_symbols(&m, 16), [(true, false); 2], "symbols by default");
        m.set_symbols(false);
        for _ in 0..10 {
            next_frame(&ctx);
            let s = m.get(&ctx, key(50, 50), 16.0, shown);
            assert_eq!(pieces(&s).map(<[Piece]>::len), Some(2), "{} while drawn again", name(&s));
        }
        assert_eq!(chunk_symbols(&m, 16), [(true, true); 2], "the old pictures kept, to be drawn again");
        GATE.open();
        wait_until("drawn again without symbols", || {
            next_frame(&ctx);
            let s = m.get(&ctx, key(50, 50), 16.0, shown);
            assert_eq!(pieces(&s).map(<[Piece]>::len), Some(2), "{}", name(&s));
            !m.busy() && chunk_symbols(&m, 16) == [(false, false); 2]
        });
        m.set_symbols(true);
        wait_until("drawn again with", || {
            next_frame(&ctx);
            let s = m.get(&ctx, key(50, 50), 16.0, shown);
            assert_eq!(pieces(&s).map(<[Piece]>::len), Some(2), "{}", name(&s));
            !m.busy() && chunk_symbols(&m, 16) == [(true, false); 2]
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A chunk being drawn with symbols when they are switched off is not kept as final:
    /// it is drawn again without them.
    #[test]
    fn chunk_drawn_across_a_symbols_switch_is_drawn_again() {
        static GATE: Gate = Gate::new();
        static STARTED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        fn held(defs: &Defs, area: &Area, k: ChunkKey, symbols: bool) -> Image {
            if symbols {
                STARTED.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                GATE.pass();
            }
            draw_chunk(defs, area, k, symbols)
        }
        let dir = tmp_dir("symbols-race");
        let mut m = DrawnMap::with(&dir, cache_7(&[plain(50, 50)]), newest(Some(7)), FETCH_WORKERS, held);
        let ctx = egui::Context::default();
        wait_until("the chunk being drawn with symbols", || {
            next_frame(&ctx);
            m.get(&ctx, key(50, 50), 4.0, whole(50, 50));
            STARTED.load(std::sync::atomic::Ordering::SeqCst) == 1
        });
        m.set_symbols(false);
        GATE.open();
        wait_until("drawn again without symbols", || {
            next_frame(&ctx);
            m.get(&ctx, key(50, 50), 4.0, whole(50, 50));
            !m.busy() && chunk_symbols(&m, 4) == [(false, false)]
        });
        assert_eq!(STARTED.load(std::sync::atomic::Ordering::SeqCst), 1, "drawn once with");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Region groups that come back corrupt (their CRC wrong, as a cut-off download)
    /// are offline, asked again later, never "no picture".
    #[test]
    fn corrupt_download_is_offline_not_no_picture() {
        struct Corrupt(Arc<FakeFetch>);
        impl osrs_map::Fetch for Corrupt {
            fn reference_table(&self, cache: u32, index: u32) -> Result<Vec<u8>, osrs_js5::Js5Error> {
                self.0.reference_table(cache, index)
            }
            fn group(&self, cache: u32, index: u32, g: &osrs_js5::GroupInfo) -> Result<Vec<u8>, osrs_js5::Js5Error> {
                let mut bytes = self.0.group(cache, index, g)?;
                if index == 5 && g.id == region_id(51, 50) {
                    bytes.truncate(bytes.len() / 2);
                }
                Ok(bytes)
            }
        }
        let dir = tmp_dir("corrupt");
        let fetch = cache_7(&[plain(50, 50), plain(51, 50)]);
        let mut m = DrawnMap::new(&dir, Arc::new(Corrupt(fetch)), newest(Some(7)));
        let ctx = egui::Context::default();
        let state = show(&mut m, &ctx, key(51, 50), 4.0, whole(51, 50));
        assert!(matches!(state, RegionState::Offline), "{}", name(&state));
        assert!(!m.none.contains(&(51, 50)) && m.offline.contains_key(&(51, 50)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Frames of Settings showing the download, until it is neither counting nor running:
    /// its last progress.
    fn settle_download(m: &mut DrawnMap, ctx: &egui::Context) -> (usize, usize, DownloadState) {
        let mut p = (0, 0, DownloadState::Counting);
        wait_until("the download still counting or running", || {
            next_frame(ctx);
            p = m.download_progress(ctx);
            !matches!(p.2, DownloadState::Counting | DownloadState::Running)
        });
        p
    }

    /// Cache 7's regions 50_50 to 55_50, and 56_50, which doesn't decode.
    fn seven_regions() -> Arc<FakeFetch> {
        let mut regions: Vec<FakeRegion> = (50..56).map(|rx| plain(rx, 50)).collect();
        regions.push(trailing(56, 50));
        cache_7(&regions)
    }

    /// Tapped again in the same run of the app, the regions on disk read for the last
    /// download aren't read and decoded again (each would be, to learn whether the good
    /// version refuses it).
    #[test]
    fn regions_read_by_a_download_are_not_read_again_at_the_next_tap() {
        let dir = tmp_dir("download-read-once");
        let fetch = seven_regions();
        Store::new(&dir, fetch.clone()).versions(Some(7)).unwrap();
        let mut m = DrawnMap::new(&dir, fetch, newest(Some(7)));
        let ctx = egui::Context::default();
        m.download_all(&ctx);
        assert_eq!(settle_download(&mut m, &ctx), (7, 7, DownloadState::Done(7)));
        let jobs = lock(&m.shared.download).jobs;
        assert_eq!(jobs, 7, "each region read once");
        m.download_all(&ctx);
        assert_eq!(settle_download(&mut m, &ctx), (7, 7, DownloadState::Done(7)));
        assert_eq!(lock(&m.shared.download).jobs, jobs, "none read again");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A region on disk counts as in only once the download has read it: while the missing
    /// ones come in, the count doesn't already read whole (MP-2, round 5).
    #[test]
    fn regions_on_disk_count_once_read() {
        static GATE: Gate = Gate::new();
        static HELD: AtomicBool = AtomicBool::new(false);
        let dir = tmp_dir("download-count-read");
        let inner = seven_regions();
        let s = Store::new(&dir, inner.clone());
        let vs = s.versions(Some(7)).unwrap();
        for rx in 50..56 {
            s.find_region(&vs, rx, 50).unwrap();
        }
        // 56_50, which doesn't decode, is never kept: the one region to fetch, first.
        let fetch = Arc::new(HeldAt { inner: inner.clone(), gate: &GATE, held: &HELD, group: region_id(56, 50), asked: Default::default() });
        let mut m = DrawnMap::new(&dir, fetch, newest(Some(7)));
        let ctx = egui::Context::default();
        assert_eq!(settle_download(&mut m, &ctx), (6, 7, DownloadState::Idle), "counted from disk");
        m.download_all(&ctx);
        wait_until("56_50's request held", || {
            next_frame(&ctx);
            m.download_progress(&ctx);
            HELD.load(Ordering::SeqCst)
        });
        assert_eq!(m.download_progress(&ctx), (0, 7, DownloadState::Running), "none read yet");
        GATE.open();
        assert_eq!(settle_download(&mut m, &ctx), (7, 7, DownloadState::Done(7)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// After a restart too, the regions on disk a download read before aren't read and
    /// decoded again: what each read found is kept on disk (PR-2, round 5).
    #[test]
    fn regions_read_before_a_restart_are_not_read_again() {
        static GATE: Gate = Gate::new();
        let dir = tmp_dir("download-read-restart");
        let inner = seven_regions();
        Store::new(&dir, inner.clone()).versions(Some(7)).unwrap(); // 50_50 on disk
        let fetch = Arc::new(GatedGroup { inner: inner.clone(), gate: &GATE, group: region_id(55, 50) });
        let mut m = DrawnMap::new(&dir, fetch.clone(), newest(Some(7)));
        let ctx = egui::Context::default();
        let base = inner.requests_to(5);
        m.download_all(&ctx);
        wait_until("51_50 to 54_50 in and 55_50 at the gate", || {
            next_frame(&ctx);
            m.download_progress(&ctx).0 == 4 && GATE.reached()
        });
        m.stop_download();
        GATE.open();
        // The stopped run's job done (its file written, and closed: on Windows a file still
        // being written can't be replaced by the next run's write of it).
        wait_until("55_50's job ended", || inner.requests_to(5) - base == 5 && lock(&m.shared.download).in_flight == 0);
        drop(m);
        // The app starts again.
        let mut m = DrawnMap::new(&dir, fetch, newest(Some(7)));
        m.download_all(&ctx);
        assert_eq!(settle_download(&mut m, &ctx), (7, 7, DownloadState::Done(7)));
        assert_eq!(lock(&m.shared.download).jobs, 3, "55_50, 56_50 and 50_50; not 51_50 to 54_50 again");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The whole map: each region not on disk is fetched once, those on disk not at all,
    /// one that doesn't decode counted in; tapped again, nothing is fetched.
    #[test]
    fn download_gets_each_missing_region_once_and_skips_those_on_disk() {
        let dir = tmp_dir("download");
        let fetch = seven_regions();
        Store::new(&dir, fetch.clone()).versions(Some(7)).unwrap(); // 50_50 on disk
        let mut m = DrawnMap::new(&dir, fetch.clone(), newest(Some(7)));
        let ctx = egui::Context::default();
        let base = fetch.requests_to(5);
        m.download_all(&ctx);
        assert_eq!(m.download_progress(&ctx).2, DownloadState::Running);
        assert_eq!(settle_download(&mut m, &ctx), (7, 7, DownloadState::Done(7)));
        assert_eq!(fetch.requests_to(5) - base, 6, "51_50 to 56_50, once each");
        m.download_all(&ctx);
        assert_eq!(settle_download(&mut m, &ctx), (7, 7, DownloadState::Done(7)));
        assert_eq!(fetch.requests_to(5) - base, 6, "nothing fetched again, 56_50 known refused");
        assert!(!m.busy(), "the map itself asked for nothing");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Stop stops it (the region being fetched is kept, none more is asked); tapped again
    /// it goes on from what is on disk, each region fetched once in all.
    #[test]
    fn stopped_download_resumes_where_it_stopped() {
        static GATE: Gate = Gate::new();
        let dir = tmp_dir("download-stop");
        let inner = seven_regions();
        Store::new(&dir, inner.clone()).versions(Some(7)).unwrap();
        let fetch = Arc::new(GatedGroup { inner: inner.clone(), gate: &GATE, group: region_id(52, 50) });
        let mut m = DrawnMap::new(&dir, fetch, newest(Some(7)));
        let ctx = egui::Context::default();
        let base = inner.requests_to(5);
        m.download_all(&ctx);
        // 51_50 in, 52_50 held at the gate (asked for: Stop before that would leave it
        // never asked, rightly, and the count below would wait for it in vain). 50_50, on
        // disk, is read last: not counted in until then, or until the run stops.
        wait_until("51_50 downloaded and 52_50 at the gate", || {
            next_frame(&ctx);
            m.download_progress(&ctx).0 == 1 && GATE.reached()
        });
        m.stop_download();
        assert_eq!(m.download_progress(&ctx), (2, 7, DownloadState::Idle), "what is on disk");
        GATE.open();
        wait_until("52_50's job ended", || inner.requests_to(5) - base == 2 && lock(&m.shared.download).in_flight == 0);
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert_eq!(inner.requests_to(5) - base, 2, "nothing more asked once stopped");
        assert_eq!(m.download_progress(&ctx), (2, 7, DownloadState::Idle), "a job of the stopped run counts nothing");
        m.download_all(&ctx);
        assert_eq!(settle_download(&mut m, &ctx), (7, 7, DownloadState::Done(7)));
        assert_eq!(inner.requests_to(5) - base, 6, "each once in all");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Offline, the download stops at once ("Stopped: offline"), what is in kept; tapped
    /// again once online it picks up where it stopped.
    #[test]
    fn offline_stops_the_download_and_tapping_again_resumes() {
        let dir = tmp_dir("download-offline");
        let fetch = seven_regions();
        let s = Store::new(&dir, fetch.clone());
        let vs = s.versions(Some(7)).unwrap();
        s.find_region(&vs, 51, 50).unwrap();
        fetch.set_offline_to(5, true);
        let mut m = DrawnMap::new(&dir, fetch.clone(), newest(Some(7)));
        let ctx = egui::Context::default();
        let base = fetch.requests_to(5);
        m.download_all(&ctx);
        assert_eq!(settle_download(&mut m, &ctx), (2, 7, DownloadState::Offline));
        assert_eq!(fetch.requests_to(5) - base, 1, "one try, then stopped");
        fetch.set_offline_to(5, false);
        m.backoff.backdate(RETRY_AFTER);
        m.download_all(&ctx);
        assert_eq!(settle_download(&mut m, &ctx), (7, 7, DownloadState::Done(7)));
        assert_eq!(fetch.requests_to(5) - base, 1 + 5, "52_50 to 56_50 once each, after the failed try");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Region 52_50's group always comes back broken (its checksum wrong), or with `http`
    /// always fails as a request does (a 404, or no network).
    struct BadRegion {
        inner: Arc<FakeFetch>,
        http: bool,
    }

    impl osrs_map::Fetch for BadRegion {
        fn reference_table(&self, cache: u32, index: u32) -> Result<Vec<u8>, osrs_js5::Js5Error> {
            self.inner.reference_table(cache, index)
        }
        fn group(&self, cache: u32, index: u32, g: &osrs_js5::GroupInfo) -> Result<Vec<u8>, osrs_js5::Js5Error> {
            let mut bytes = self.inner.group(cache, index, g)?;
            if index == 5 && g.id == region_id(52, 50) {
                if self.http {
                    return Err(osrs_js5::Js5Error::Http("404 Not Found".into()));
                }
                bytes.truncate(bytes.len() / 2);
            }
            Ok(bytes)
        }
    }

    /// A region that fails every time while the network is up (its bytes never match their
    /// checksum) doesn't stop the download there: it is tried again at the end of the run,
    /// then left out; every other region comes in, and the map isn't called whole.
    #[test]
    fn a_region_failing_with_the_network_up_is_left_out() {
        let dir = tmp_dir("download-bad-region");
        let inner = seven_regions();
        Store::new(&dir, inner.clone()).versions(Some(7)).unwrap();
        let mut m = DrawnMap::new(&dir, Arc::new(BadRegion { inner: inner.clone(), http: false }), newest(Some(7)));
        let ctx = egui::Context::default();
        let base = inner.requests_to(5);
        m.download_all(&ctx);
        assert_eq!(settle_download(&mut m, &ctx), (6, 7, DownloadState::Idle), "all but 52_50 in");
        // What is on disk counted again once the run is over: the same count (56_50, which
        // the good version refuses, counted in as the run counted it).
        wait_until("the count after the run", || {
            next_frame(&ctx);
            m.download_progress(&ctx);
            let dl = lock(&m.shared.download);
            !dl.count_due && !dl.counting
        });
        assert_eq!(m.download_progress(&ctx), (6, 7, DownloadState::Idle), "the recount agrees");
        assert_eq!(inner.requests_to(5) - base, 5 + 2, "51_50 and 53_50 to 56_50 once, 52_50 twice");
        assert!(Store::new(&dir, no_network()).whole().is_none(), "not recorded whole");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A region whose request fails every time as offline (OpenRS2 answering 404 for it)
    /// stops the download, as offline does; tapped again, it is asked for last, so every
    /// other region comes in first.
    #[test]
    fn a_region_failing_offline_every_time_goes_last_on_the_next_tap() {
        let dir = tmp_dir("download-404");
        let inner = seven_regions();
        Store::new(&dir, inner.clone()).versions(Some(7)).unwrap();
        let mut m = DrawnMap::new(&dir, Arc::new(BadRegion { inner: inner.clone(), http: true }), newest(Some(7)));
        let ctx = egui::Context::default();
        m.download_all(&ctx);
        assert_eq!(settle_download(&mut m, &ctx), (2, 7, DownloadState::Offline), "50_50 and 51_50 in, stopped at 52_50");
        m.backoff.backdate(RETRY_AFTER);
        m.download_all(&ctx);
        assert_eq!(settle_download(&mut m, &ctx), (6, 7, DownloadState::Offline), "the others in, 52_50 last");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The first request for region `group` waits at `gate`; `held` says it is waiting;
    /// `asked` counts its requests.
    struct HeldAt {
        inner: Arc<FakeFetch>,
        gate: &'static Gate,
        held: &'static std::sync::atomic::AtomicBool,
        group: u32,
        asked: std::sync::atomic::AtomicUsize,
    }

    impl osrs_map::Fetch for HeldAt {
        fn reference_table(&self, cache: u32, index: u32) -> Result<Vec<u8>, osrs_js5::Js5Error> {
            self.inner.reference_table(cache, index)
        }
        fn group(&self, cache: u32, index: u32, g: &osrs_js5::GroupInfo) -> Result<Vec<u8>, osrs_js5::Js5Error> {
            if index == 5 && g.id == self.group {
                self.asked.fetch_add(1, Ordering::SeqCst);
                self.held.store(true, Ordering::SeqCst);
                self.gate.pass();
            }
            self.inner.group(cache, index, g)
        }
    }

    /// While the download's request hangs, a region the map shows is fetched and drawn:
    /// the download never takes the map's last worker.
    #[test]
    fn the_download_never_delays_a_region_the_map_view_asks_for() {
        static GATE: Gate = Gate::new();
        static HELD: AtomicBool = AtomicBool::new(false);
        let dir = tmp_dir("download-view");
        let inner = seven_regions();
        Store::new(&dir, inner.clone()).versions(Some(7)).unwrap();
        let fetch = Arc::new(HeldAt { inner: inner.clone(), gate: &GATE, held: &HELD, group: region_id(51, 50), asked: Default::default() });
        let mut m = DrawnMap::new(&dir, fetch, newest(Some(7)));
        let ctx = egui::Context::default();
        m.download_all(&ctx);
        wait_until("the download's request held", || {
            next_frame(&ctx);
            m.download_progress(&ctx);
            HELD.load(Ordering::SeqCst)
        });
        let state = show(&mut m, &ctx, key(55, 50), 4.0, whole(55, 50));
        assert!(pieces(&state).is_some_and(|p| !p.is_empty()), "{} while the download waits", name(&state));
        assert_eq!(m.download_progress(&ctx).2, DownloadState::Running);
        GATE.open();
        assert_eq!(settle_download(&mut m, &ctx), (7, 7, DownloadState::Done(7)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// While the download's request for a region hangs, the map view asking for that
    /// region waits for it only so long: then the region is offline for now (asked again
    /// later) and the worker is free, so another region still draws. The region is
    /// fetched once in all (MP-1, round 5).
    #[test]
    fn the_map_view_waits_only_so_long_for_the_downloads_fetch_of_its_region() {
        static GATE: Gate = Gate::new();
        static HELD: AtomicBool = AtomicBool::new(false);
        let dir = tmp_dir("download-same-region");
        let inner = seven_regions();
        Store::new(&dir, inner.clone()).versions(Some(7)).unwrap();
        let fetch = Arc::new(HeldAt { inner: inner.clone(), gate: &GATE, held: &HELD, group: region_id(51, 50), asked: Default::default() });
        let mut m = DrawnMap::new(&dir, fetch.clone(), newest(Some(7)));
        m.patience = std::time::Duration::from_millis(200);
        let ctx = egui::Context::default();
        m.download_all(&ctx);
        wait_until("the download's request held", || {
            next_frame(&ctx);
            m.download_progress(&ctx);
            HELD.load(Ordering::SeqCst)
        });
        let state = show(&mut m, &ctx, key(51, 50), 4.0, whole(51, 50));
        assert!(matches!(state, RegionState::Offline), "{} while the download's request hangs", name(&state));
        let state = show(&mut m, &ctx, key(55, 50), 4.0, whole(55, 50));
        assert!(pieces(&state).is_some_and(|p| !p.is_empty()), "{}: the worker is free", name(&state));
        assert_eq!(m.download_progress(&ctx).2, DownloadState::Running);
        GATE.open();
        assert_eq!(settle_download(&mut m, &ctx), (7, 7, DownloadState::Done(7)));
        assert_eq!(fetch.asked.load(Ordering::SeqCst), 1, "51_50 fetched once");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// After a restart, what is downloaded is counted from disk (off the UI thread,
    /// starting no worker and asking nothing): part, all, and all of an older version
    /// once a newer one with new regions is adopted.
    #[test]
    fn progress_is_counted_from_disk_after_a_restart() {
        let dir = tmp_dir("download-count");
        let fetch = seven_regions();
        let s = Store::new(&dir, fetch.clone());
        let vs = s.versions(Some(7)).unwrap();
        s.find_region(&vs, 51, 50).unwrap();
        let ctx = egui::Context::default();
        let restart = || DrawnMap::new(&dir, no_network(), newest(None));
        let mut m = restart();
        assert_eq!(settle_download(&mut m, &ctx), (2, 7, DownloadState::Idle));
        assert!(m.running.is_none(), "counting starts no worker");

        let mut m = DrawnMap::new(&dir, fetch.clone(), newest(Some(7)));
        m.download_all(&ctx);
        assert_eq!(settle_download(&mut m, &ctx), (7, 7, DownloadState::Done(7)));
        let before = fetch.requests();
        let mut m = restart();
        assert_eq!(settle_download(&mut m, &ctx), (7, 7, DownloadState::Done(7)), "56_50 known refused");
        assert_eq!(fetch.requests(), before);

        // Cache 8 adds 57_50: the whole map of 7 is no longer the whole map.
        let mut regions: Vec<FakeRegion> = (50..56).map(|rx| plain(rx, 50)).collect();
        regions.push(plain(57, 50));
        fetch.add_cache(8, &def_groups(), &regions);
        Store::new(&dir, fetch.clone()).versions(Some(8)).unwrap();
        let mut m = restart();
        assert_eq!(settle_download(&mut m, &ctx), (6, 7, DownloadState::Changed));
        let mut m = DrawnMap::new(&dir, fetch.clone(), newest(Some(8)));
        m.download_all(&ctx);
        assert_eq!(settle_download(&mut m, &ctx), (7, 7, DownloadState::Done(8)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// While a region job of the map holds one worker, the download doesn't take the
    /// other: a region the map asks for next must find a worker free.
    #[test]
    fn the_download_waits_while_the_map_holds_a_worker() {
        static GATE: Gate = Gate::new();
        static HELD: AtomicBool = AtomicBool::new(false);
        let dir = tmp_dir("download-busy");
        let inner = seven_regions();
        Store::new(&dir, inner.clone()).versions(Some(7)).unwrap();
        let fetch = Arc::new(HeldAt { inner: inner.clone(), gate: &GATE, held: &HELD, group: region_id(55, 50), asked: Default::default() });
        let mut m = DrawnMap::new(&dir, fetch, newest(Some(7)));
        let ctx = egui::Context::default();
        wait_until("the map's region job held", || {
            next_frame(&ctx);
            m.get(&ctx, key(55, 50), 4.0, whole(55, 50));
            HELD.load(Ordering::SeqCst)
        });
        let base = inner.requests();
        m.download_all(&ctx);
        for _ in 0..20 {
            next_frame(&ctx);
            m.download_progress(&ctx);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(inner.requests(), base, "no download request while the map holds a worker");
        assert_eq!(m.download_progress(&ctx), (0, 0, DownloadState::Running), "not even planned");
        GATE.open();
        assert_eq!(settle_download(&mut m, &ctx), (7, 7, DownloadState::Done(7)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A newer version adopted while the download runs: it plans again with it and ends
    /// with that version's whole map.
    #[test]
    fn a_version_change_during_the_download_plans_again() {
        static GATE: Gate = Gate::new();
        let dir = tmp_dir("download-replan");
        let inner = seven_regions();
        Store::new(&dir, inner.clone()).versions(Some(7)).unwrap();
        let fetch = Arc::new(GatedGroup { inner: inner.clone(), gate: &GATE, group: region_id(52, 50) });
        let mut m = DrawnMap::new(&dir, fetch, newest(Some(7)));
        let ctx = egui::Context::default();
        m.download_all(&ctx);
        // (50_50, on disk, is read last: counted in then.)
        wait_until("51_50 downloaded", || {
            next_frame(&ctx);
            m.download_progress(&ctx).0 == 1
        });
        let mut regions: Vec<FakeRegion> = (50..56).map(|rx| plain(rx, 50)).collect();
        regions.push(plain(57, 50));
        inner.add_cache(8, &def_groups(), &regions);
        m.newest_known(8);
        wait_until("cache 8 adopted", || {
            next_frame(&ctx);
            m.get(&ctx, key(50, 50), 4.0, whole(50, 50));
            m.versions.as_ref().and_then(|v| v.good.as_ref()).is_some_and(|g| g.cache_id == 8)
        });
        GATE.open();
        assert_eq!(settle_download(&mut m, &ctx), (7, 7, DownloadState::Done(8)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The download's own plan opens a newer version than the map draws: the map takes it
    /// from the plan without planning the download again (MP-3, round 5).
    #[test]
    fn the_downloads_own_plan_is_kept_when_the_map_takes_its_versions() {
        let dir = tmp_dir("download-own-plan");
        let inner = seven_regions();
        Store::new(&dir, inner.clone()).versions(Some(7)).unwrap();
        let known = Arc::new(std::sync::atomic::AtomicU32::new(7));
        let n = Arc::clone(&known);
        let mut m = DrawnMap::new(&dir, inner.clone(), Arc::new(move || Some(n.load(Ordering::SeqCst))));
        let ctx = egui::Context::default();
        show(&mut m, &ctx, key(50, 50), 4.0, whole(50, 50));
        let mut regions: Vec<FakeRegion> = (50..56).map(|rx| plain(rx, 50)).collect();
        regions.push(plain(57, 50));
        inner.add_cache(8, &def_groups(), &regions);
        // Cache 8 is out, and the map doesn't know yet: the download's plan opens it.
        known.store(8, Ordering::SeqCst);
        m.download_all(&ctx);
        // The map shown meanwhile, so it takes in what the plan sends back.
        let mut p = (0, 0, DownloadState::Running);
        wait_until("the download running", || {
            next_frame(&ctx);
            m.get(&ctx, key(50, 50), 4.0, whole(50, 50));
            p = m.download_progress(&ctx);
            p.2 != DownloadState::Running
        });
        assert_eq!(p, (7, 7, DownloadState::Done(8)));
        assert_eq!(m.versions.as_ref().and_then(|v| v.good.as_ref()).map(|g| g.cache_id), Some(8), "the map took 8");
        assert_eq!(lock(&m.shared.download).plans, 1, "planned once");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The download's region jobs ask for no repaint: they feed no screen, and Settings,
    /// which shows the count, asks for its own while it is shown. Only its plan's end does,
    /// for the map to take what it opened (PR-1, round 5).
    #[test]
    fn the_downloads_region_jobs_ask_for_no_repaint() {
        static GATE: Gate = Gate::new();
        let dir = tmp_dir("download-repaints");
        let inner = seven_regions();
        Store::new(&dir, inner.clone()).versions(Some(7)).unwrap();
        let fetch = Arc::new(GatedGroup { inner, gate: &GATE, group: region_id(52, 50) });
        let mut m = DrawnMap::new(&dir, fetch, newest(Some(7)));
        let ctx = egui::Context::default();
        m.download_all(&ctx);
        wait_until("52_50 at the gate", || {
            next_frame(&ctx);
            GATE.reached()
        });
        // The plan's repaint (and 51_50's, if any) taken.
        for _ in 0..3 {
            next_frame(&ctx);
        }
        assert!(!ctx.has_requested_repaint(), "settled");
        GATE.open();
        // No frame meanwhile: a repaint asked would still be pending.
        wait_until("the download done", || matches!(lock(&m.shared.download).state, DownloadState::Done(_)));
        assert!(!ctx.has_requested_repaint(), "52_50 to 56_50 and 50_50 asked for none");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A stopped count takes in a region being read only by this run's job: an earlier
    /// run's job still reading counts nothing more after its run, so Stop, Download, Stop
    /// within one read counts it once (round-5 review, Minor 1).
    #[test]
    fn a_stopped_count_takes_in_only_this_runs_reads() {
        let dir = tmp_dir("download-stop-count");
        let store = Store::new(&dir, no_network());
        let shared = Shared::default();
        let old_run = {
            let mut dl = lock(&shared.download);
            (dl.state, dl.total) = (DownloadState::Running, 3);
            dl.todo = VecDeque::from([((50, 50), true), ((51, 50), true)]);
            // A job of this run takes 50_50, on disk, as the pool's `idle` hands it out.
            dl.todo.pop_front();
            dl.in_flight += 1;
            dl.reading_on_disk += 1;
            let run = dl.run;
            dl.stop(DownloadState::Idle);
            dl.restart(DownloadState::Idle);
            assert_eq!(dl.done, 2, "51_50 and the one being read");
            // Tapped again and stopped before its plan (the old job holds the slot).
            dl.restart(DownloadState::Running);
            dl.stop(DownloadState::Idle);
            dl.restart(DownloadState::Idle);
            assert_eq!(dl.done, 2, "the old run's read counted once");
            run
        };
        downloaded(&shared, &store, old_run, (50, 50), true, None);
        assert_eq!(lock(&shared.download).done, 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Other versions adopted while the download runs: the regions on disk it hadn't read
    /// are counted in again before it plans anew, so a stop (or an offline plan) before the
    /// new plan shows what is on disk (round-5 review, Minor 1).
    #[test]
    fn a_replan_counts_in_what_is_on_disk_first() {
        let dir = tmp_dir("download-replan-count");
        let inner = seven_regions();
        let vs7 = Store::new(&dir, inner.clone()).versions(Some(7)).unwrap();
        let mut regions: Vec<FakeRegion> = (50..56).map(|rx| plain(rx, 50)).collect();
        regions.push(plain(57, 50));
        inner.add_cache(8, &def_groups(), &regions);
        let vs8 = Store::new(&dir, inner.clone()).versions(Some(8)).unwrap();
        let mut m = DrawnMap::new(&dir, inner, newest(Some(8)));
        m.versions = Some(vs7.clone());
        {
            let mut dl = lock(&m.shared.download);
            (dl.state, dl.total, dl.done, dl.versions) = (DownloadState::Running, 7, 1, Some(vs7));
            dl.todo = VecDeque::from([((52, 50), false), ((50, 50), true), ((51, 50), true)]);
        }
        m.adopt(vs8);
        let mut dl = lock(&m.shared.download);
        assert_eq!((dl.state, dl.versions.is_none()), (DownloadState::Running, true), "planned anew");
        assert_eq!(dl.done, 3, "the one in, and 50_50 and 51_50 on disk");
        dl.stop(DownloadState::Idle);
        assert_eq!(dl.done, 3, "stopped before the new plan: what is on disk");
        drop(dl);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A map file that can't be written (the disk full, say) stops the download with
    /// "couldn't save", never counted in or called done.
    #[test]
    fn a_failed_save_stops_the_download() {
        // A region file can't be written: `groups` is a file.
        let dir = tmp_dir("download-save");
        let fetch = seven_regions();
        Store::new(&dir, fetch.clone()).versions(Some(7)).unwrap();
        std::fs::remove_dir_all(dir.join("map/groups")).unwrap();
        std::fs::write(dir.join("map/groups"), b"not a folder").unwrap();
        let mut m = DrawnMap::new(&dir, fetch.clone(), newest(Some(7)));
        let ctx = egui::Context::default();
        m.download_all(&ctx);
        assert_eq!(settle_download(&mut m, &ctx), (0, 7, DownloadState::SaveFailed));
        // whole.txt can't be written: every region is in, but it isn't done.
        let dir2 = tmp_dir("download-save-whole");
        Store::new(&dir2, fetch.clone()).versions(Some(7)).unwrap();
        std::fs::create_dir_all(dir2.join("map/whole.txt")).unwrap();
        let mut m = DrawnMap::new(&dir2, fetch, newest(Some(7)));
        m.download_all(&ctx);
        assert_eq!(settle_download(&mut m, &ctx).2, DownloadState::SaveFailed);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&dir2);
    }

    /// A plan's versions that arrive after the map took newer ones don't step it back.
    #[test]
    fn an_older_plan_result_does_not_step_the_map_back() {
        let dir = tmp_dir("plan-older");
        let fetch = cache_7(&[plain(50, 50)]);
        let old = Store::new(&dir, fetch.clone()).versions(Some(7)).unwrap();
        fetch.add_cache(8, &def_groups(), &[plain(50, 50)]);
        let mut m = DrawnMap::new(&dir, fetch, newest(Some(8)));
        let ctx = egui::Context::default();
        assert!(pieces(&show(&mut m, &ctx, key(50, 50), 4.0, whole(50, 50))).is_some());
        let good = |m: &DrawnMap| m.versions.as_ref().and_then(|v| v.good.as_ref()).map(|g| g.cache_id);
        assert_eq!(good(&m), Some(8));
        m.fetched(Job::Plan(0), Done::Ran(Fetched::Versions(Ok(old), 0)));
        assert_eq!(good(&m), Some(8), "not stepped back to 7");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A plan's versions with the same ids, opened before the newest was refused, don't
    /// hide that the map is from an older game version.
    #[test]
    fn an_equal_plan_result_keeps_the_newest_refused() {
        let dir = tmp_dir("plan-equal");
        let fetch = cache_7(&[plain(50, 50)]);
        let before = Store::new(&dir, fetch.clone()).versions(Some(7)).unwrap();
        assert!(!before.newest_refused);
        let mut odd = def_groups();
        odd.config.groups[1].files = vec![0];
        odd.overlays = vec![9, 0];
        fetch.add_cache(8, &odd, &[plain(50, 50)]);
        let mut m = DrawnMap::new(&dir, fetch, newest(Some(8)));
        let ctx = egui::Context::default();
        assert!(pieces(&show(&mut m, &ctx, key(50, 50), 4.0, whole(50, 50))).is_some());
        assert!(m.older(), "the newest refused");
        m.fetched(Job::Plan(0), Done::Ran(Fetched::Versions(Ok(before), 0)));
        assert!(m.older(), "still said");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
