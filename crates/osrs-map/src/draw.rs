//! The map's ground drawn for one chunk of a region, at a chosen number of pixels per
//! tile, as RuneLite's `MapImageDumper.java` draws it (BSD-2-Clause: `drawMap`,
//! `drawTile` and the per-plane `drawMap`): underlays blended over their neighbours,
//! overlays over their shapes ([`overlay_polygon`]), bridges and the settings bits; over
//! each floor's ground its walls, doors and map scene sprites (`drawObjects`); then the
//! floors below the one shown darkened beneath it.
//!
//! Walls and doors are clean shapes a quarter of a tile wide at every scale (the game's
//! world-map proportions, not RuneLite's 1 px lines), in RuneLite's colours without its
//! random variation: at least a pixel from [`WALLS_FROM`] px a tile, left out below it
//! (a quarter of a tile rounds to nothing). Map scenes are drawn at RuneLite's pixel
//! positions, scaled by an integer with nearest neighbour, so they stay pixel-sharp; below
//! [`SPRITES_FROM`] px a tile (a screen showing 4 px a tile or fewer) they would be specks
//! and are left out, and with symbols off (the app's "Show map symbols") they are left out
//! at every scale.
//!
//! A region is drawn in square chunks of at most [`CHUNK_PX`] pixels: at bucket `b` px
//! per tile a chunk is [`chunk_tiles`]`(b)` tiles square. Nothing drawn is transparent.

use crate::colour::{blend_mean, blend_terms};
use crate::defs::MAX_SCENE_SIDE;
use crate::{overlay_polygon, Defs, Loc, Region, Sprite, Tile, PLANES, SIDE};

/// The scales chunks are drawn at, in pixels per tile.
pub const BUCKETS: [u16; 8] = [1, 2, 4, 8, 16, 32, 64, 128];
/// The most pixels along a chunk's side.
pub const CHUNK_PX: u32 = 512;

/// The bucket to draw at for `px_per_tile` on screen: the smallest at least as large,
/// else the largest.
pub fn bucket_for(px_per_tile: f32) -> u16 {
    BUCKETS.into_iter().find(|&b| px_per_tile <= f32::from(b)).unwrap_or(BUCKETS[BUCKETS.len() - 1])
}

/// Tiles along a chunk's side at `bucket`: `CHUNK_PX / bucket`, at most a region's 64.
pub fn chunk_tiles(bucket: u16) -> u8 {
    (CHUNK_PX / u32::from(bucket.max(1))).clamp(1, SIDE as u32) as u8
}

/// One chunk's picture: region `rx`, `ry`, floor `floor`, at `bucket` px per tile, the
/// chunk `cx` east and `cy` north (in chunks) from the region's south-west corner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ChunkKey {
    pub floor: u8,
    pub rx: u8,
    pub ry: u8,
    pub bucket: u16,
    pub cx: u8,
    pub cy: u8,
}

/// A region and its eight neighbours, `[dx + 1][dy + 1]` (east and north positive); the
/// centre is the region drawn. An absent neighbour counts as no tiles.
pub struct Area<'a> {
    pub regions: [[Option<&'a Region>; 3]; 3],
}

impl<'a> Area<'a> {
    /// `centre` without neighbours.
    pub fn alone(centre: &'a Region) -> Area<'a> {
        let mut regions = [[None; 3]; 3];
        regions[1][1] = Some(centre);
        Area { regions }
    }

    /// The tile at `x`, `y` from the centre's south-west corner (up to a region beyond).
    fn tile(&self, plane: usize, x: i32, y: i32) -> Option<Tile> {
        let side = SIDE as i32;
        let (dx, dy) = (x.div_euclid(side) + 1, y.div_euclid(side) + 1);
        let r = self.regions.get(usize::try_from(dx).ok()?)?.get(usize::try_from(dy).ok()?)?.as_ref()?;
        Some(r.tile(plane, x.rem_euclid(side) as usize, y.rem_euclid(side) as usize))
    }
}

/// An RGBA picture, 8 bits a channel, row 0 north; alpha is 0 or 255.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// RuneLite's `BLEND`: the reach of the underlay blend.
const BLEND: i32 = 5;

/// Draws the ground of chunk `key` of `area`'s centre (which passed [`Defs::check`]),
/// with its map scene sprites only if `symbols`. The floor is at most 3 and the bucket 1
/// to [`CHUNK_PX`] (so a side is at most `CHUNK_PX`); tiles past the region's edge, and
/// an area without a centre, draw nothing.
pub fn draw_chunk(defs: &Defs, area: &Area, key: ChunkKey, symbols: bool) -> Image {
    let b = key.bucket.clamp(1, CHUNK_PX as u16);
    let n = usize::from(chunk_tiles(b));
    let side = n * usize::from(b);
    let mut out = vec![0u32; side * side];
    if let Some(centre) = area.regions[1][1] {
        let floor = usize::from(key.floor).min(PLANES - 1);
        let mut ground = Ground { defs, area, centre, x0: usize::from(key.cx) * n, y0: usize::from(key.cy) * n, n, b: usize::from(b), symbols, blends: Default::default() };
        // Per pixel the topmost layer drawn there, from the floor down; layers below the
        // floor with each channel halved once.
        for z in 0..=floor {
            let mut layer = ground.layer(z);
            ground.locs(&mut layer, z);
            for (o, &p) in out.iter_mut().zip(&layer) {
                if p != 0 {
                    *o = if z < floor { OPAQUE | (p >> 1 & 0x7F_7F7F) } else { p };
                }
            }
        }
    }
    let rgba = out.iter().flat_map(|&p| [(p >> 16) as u8, (p >> 8) as u8, p as u8, (p >> 24) as u8]).collect();
    Image { width: side as u32, height: side as u32, rgba }
}

/// The alpha of a drawn pixel, in `0xAARRGGBB`; 0 is nothing drawn.
const OPAQUE: u32 = 0xFF00_0000;

/// One chunk's drawing: tiles `x0..x0 + n`, `y0..y0 + n` of `centre`, `b` px each.
struct Ground<'a> {
    defs: &'a Defs,
    area: &'a Area<'a>,
    centre: &'a Region,
    x0: usize,
    y0: usize,
    n: usize,
    b: usize,
    /// Map scene sprites are drawn (from [`SPRITES_FROM`] px a tile).
    symbols: bool,
    /// Per plane, once needed: the blended underlay colour of each chunk tile (x major),
    /// 0 for none. A blend is never 0 (`hsl_to_rgb_full` gives black as 1), so 0 is
    /// free, as in RuneLite's `underlayRgb != 0` test.
    blends: [Option<Vec<u32>>; PLANES],
}

impl Ground<'_> {
    /// Layer `z` (RuneLite `drawMap(image, …, z, region)`): per tile, plane `z`, or the
    /// plane above for a bridge (settings bit 2 on plane 1), with plane 0 beneath it on
    /// layer 0; none when hidden (bits 8 "shown below" or 16 "hidden" on plane `z`); and
    /// over it the plane above when that plane has bit 8.
    fn layer(&mut self, z: usize) -> Vec<u32> {
        let mut px = vec![0u32; self.n * self.b * self.n * self.b];
        for tx in 0..self.n {
            for ty in 0..self.n {
                let (x, y) = (self.x0 + tx, self.y0 + ty);
                if x >= SIDE || y >= SIDE {
                    continue;
                }
                let settings = |plane| self.centre.tile(plane, x, y).settings;
                let bridge = settings(1) & 2 != 0;
                let tz = z + usize::from(bridge);
                if tz >= PLANES {
                    continue;
                }
                if settings(z) & 24 == 0 {
                    if z == 0 && bridge {
                        self.tile(&mut px, 0, tx, ty);
                    }
                    self.tile(&mut px, tz, tx, ty);
                }
                if tz < PLANES - 1 && settings(z + 1) & 8 != 0 {
                    self.tile(&mut px, tz + 1, tx, ty);
                }
            }
        }
        px
    }

    /// Draws chunk tile `tx`, `ty` of plane `p` over `px`: the overlay over its shape,
    /// the blended underlay on the rest (or only the overlay without an underlay); an
    /// overlay not drawn leaves its part as it was.
    fn tile(&mut self, px: &mut [u32], p: usize, tx: usize, ty: usize) {
        let t = self.centre.tile(p, self.x0 + tx, self.y0 + ty);
        let under = match t.underlay {
            Some(_) => self.blend(p, tx, ty),
            None => None,
        };
        let (inside, outside, poly) = match t.overlay {
            None => (under, None, None),
            Some(o) => (self.defs.overlay(o), under, overlay_polygon(t.shape, t.rotation)),
        };
        let b = self.b;
        let width = self.n * b;
        let (left, top) = (tx * b, (self.n - 1 - ty) * b);
        let poly = poly.map(|v| half_px(v, b));
        for j in 0..b {
            for i in 0..b {
                let centre = pixel_centre(i, j, b);
                let colour = match &poly {
                    Some(poly) if !contains(poly, centre) => outside,
                    _ => inside,
                };
                if let Some(rgb) = colour {
                    px[(top + j) * width + left + i] = OPAQUE | rgb;
                }
            }
        }
    }

    /// The blended underlay colour of chunk tile `tx`, `ty` on plane `p`; `None` when no
    /// tile around has a known underlay.
    ///
    /// RuneLite's running sums add the column `BLEND` east and take away the one `BLEND`
    /// west, and likewise north and south, so the window is 4 tiles west and south and
    /// 5 east and north (10 × 10), not the 11 × 11 its `BLEND` suggests. Followed as
    /// written (ruling P1). Each sample adds `hue × 256 / mult` (truncated per sample),
    /// as RuneLite's `hues[…] += underlay.getHue() * 256 / underlay.getHueMultiplier()`;
    /// its multiplier sum is kept but never used.
    fn blend(&mut self, p: usize, tx: usize, ty: usize) -> Option<u32> {
        let n = self.n;
        let blends = self.blends[p].get_or_insert_with(|| {
            // The terms of each tile from 4 before the chunk to 5 after, then the sums.
            let reach = (BLEND - 1) as usize + n + BLEND as usize;
            let (x0, y0) = (self.x0 as i32 - (BLEND - 1), self.y0 as i32 - (BLEND - 1));
            let mut terms = vec![None; reach * reach];
            for (k, term) in terms.iter_mut().enumerate() {
                let (x, y) = (x0 + (k / reach) as i32, y0 + (k % reach) as i32);
                *term = self.area.tile(p, x, y).and_then(|t| self.defs.underlay(t.underlay?)).map(blend_terms);
            }
            let window = (2 * BLEND) as usize;
            let mut out = vec![0; n * n];
            for (k, o) in out.iter_mut().enumerate() {
                let (tx, ty) = (k / n, k % n);
                let (mut hue, mut sat, mut light, mut count) = (0, 0, 0, 0);
                for wx in tx..tx + window {
                    for (h, s, l) in terms[wx * reach + ty..wx * reach + ty + window].iter().flatten() {
                        hue += h;
                        sat += s;
                        light += l;
                        count += 1;
                    }
                }
                if count > 0 {
                    *o = blend_mean(hue, sat, light, count);
                }
            }
            out
        });
        Some(blends[tx * n + ty]).filter(|&c| c != 0)
    }
}

/// RuneLite's `wallColor` and `doorColor`, without the random variation it adds per run.
const WALL: u32 = 0xEEEEEE;
const DOOR: u32 = 0xEE0000;
/// The fewest pixels a tile at which walls and doors are drawn (at 1 a quarter of a tile
/// is no pixel).
const WALLS_FROM: i64 = 2;
/// The fewest pixels a tile at which map scene sprites are drawn: bucket 8, so only where
/// the screen shows more than 4 px a tile (at bucket 4 a sprite would be shown shrunk
/// below its own pixels).
const SPRITES_FROM: i64 = 8;
/// The most tiles a map scene sprite covers along a side: [`MAX_SCENE_SIDE`] pixels at
/// 4 a tile.
const SCENE_TILES: i64 = MAX_SCENE_SIDE as i64 / 4;

/// How far past a chunk's edges the regions its drawing reads lie, in tiles, toward the
/// west, east, south and north: the underlay blend's 5 (and walls, on their own tile),
/// and with map scene sprites (`symbols` and `bucket` at least [`SPRITES_FROM`]) each
/// sprite's reach. A sprite stands east of its loc's tile up to [`SCENE_TILES`], south of
/// its anchor up to as many and one more (a wall type with size_y 0), and its anchor
/// is `max(2, offset_y)` or `size_y` tiles north of the loc, any number: so its reach to
/// the south is unbounded. Only the eight neighbours are read ([`Area`]): a sprite from
/// two regions south (offset_y past 64) is not drawn; the game has none (offsets it
/// stores as negative read as 65 000 and more and are far off the map anyway).
pub fn chunk_reach(bucket: u16, symbols: bool) -> [i64; 4] {
    let blend = i64::from(BLEND);
    if symbols && i64::from(bucket) >= SPRITES_FROM {
        [blend.max(SCENE_TILES), blend, i64::MAX, blend.max(SCENE_TILES + 1)]
    } else {
        [blend; 4]
    }
}

type Rect = [(f32, f32); 4];

const fn rect(x0: f32, y0: f32, x1: f32, y1: f32) -> Rect {
    [(x0, y0), (x1, y0), (x1, y1), (x0, y1)]
}

/// A wall's width: a quarter of a tile.
const Q: f32 = 0.25;
/// Walls along the tile's west, north, east and south edges (rotations 0 to 3), inside it.
static EDGES: [Rect; 4] = [rect(0.0, 0.0, Q, 1.0), rect(0.0, 1.0 - Q, 1.0, 1.0), rect(1.0 - Q, 0.0, 1.0, 1.0), rect(0.0, 0.0, 1.0, Q)];
/// Corner posts in the north-west, north-east, south-east and south-west (rotations 0 to 3).
static CORNERS: [Rect; 4] = [rect(0.0, 1.0 - Q, Q, 1.0), rect(1.0 - Q, 1.0 - Q, 1.0, 1.0), rect(1.0 - Q, 0.0, 1.0, Q), rect(0.0, 0.0, Q, Q)];
/// Half a diagonal wall's width along an edge: a band `Q` wide across, centred on the
/// diagonal, meets the tile's edges `Q / 2 · √2` from the corner.
const D: f32 = Q / 2.0 * std::f32::consts::SQRT_2;
/// Diagonal walls, clipped to the tile: south-west to north-east, and north-west to
/// south-east.
static SW_NE: [(f32, f32); 6] = [(0.0, 0.0), (D, 0.0), (1.0, 1.0 - D), (1.0, 1.0), (1.0 - D, 1.0), (0.0, D)];
static NW_SE: [(f32, f32); 6] = [(0.0, 1.0), (D, 1.0), (1.0, D), (1.0, 0.0), (1.0 - D, 0.0), (0.0, 1.0 - D)];

/// The shapes a wall of loc type `kind` (0, 2, 3 or 9) and `rotation` covers in its tile:
/// type 0 one edge; 2 two (the rotation's edge and the next clockwise); 3 a corner post;
/// 9 a diagonal (south-west to north-east for rotations 0 and 2).
fn wall_shapes(kind: u8, rotation: u8) -> [Option<&'static [(f32, f32)]>; 2] {
    let r = usize::from(rotation & 3);
    match kind {
        0 => [Some(&EDGES[r]), None],
        2 => [Some(&EDGES[r]), Some(&EDGES[(r + 1) & 3])],
        3 => [Some(&CORNERS[r]), None],
        9 if r % 2 == 0 => [Some(&SW_NE), None],
        9 => [Some(&NW_SE), None],
        _ => [None, None],
    }
}

/// Whether loc `l` of region `r` is drawn on layer `z`, by the settings of its own tile
/// as the ground's (RuneLite's `planeLocs` and `pushDownLocs`): on plane `tz` (`z`, or
/// `z + 1` under a bridge) unless plane `z` hides the tile (bits 8 or 16), or on plane
/// `tz + 1` when plane `z + 1` has bit 8 ("shown below").
fn on_layer(r: &Region, l: &Loc, z: usize) -> bool {
    let settings = |plane| r.tile(plane, usize::from(l.x), usize::from(l.y)).settings;
    let tz = z + usize::from(settings(1) & 2 != 0);
    let plane = usize::from(l.plane);
    (plane == tz && settings(z) & 24 == 0) || (z < PLANES - 1 && plane == tz + 1 && settings(z + 1) & 8 != 0)
}

/// The pixels of a chunk's picture that lie on the centre region's tiles.
struct Clip {
    /// The picture's side.
    side: i64,
    /// Columns before this, rows from `top`.
    right: i64,
    top: i64,
}

impl Clip {
    fn index(&self, x: i64, y: i64) -> Option<usize> {
        ((0..self.right).contains(&x) && (self.top..self.side).contains(&y)).then(|| (y * self.side + x) as usize)
    }
}

impl Ground<'_> {
    /// Layer `z`'s walls and doors, then its map scene sprites, over `px` (RuneLite
    /// `drawObjects`): of the centre's and the neighbours' locs, each whose wall or sprite
    /// covers part of the chunk, clipped to it. Unknown loc types and ids draw nothing.
    ///
    /// A loc's anchor tile is `(x, y + size_y − 1)`. Types 0 to 3 and 9 with a map scene
    /// draw its sprite there and no line; else types 0, 2, 3 and 9 draw their
    /// [`wall_shapes`]. Types 10, 11 and 22 with a map scene draw its sprite with
    /// `max(2, offset_y)` in place of `size_y`. A sprite's top-left is RuneLite's pixel
    /// with `MAP_SCALE` = `b`: `x·b`, `(64 − size_y − y)·b + b` (region frame, y down),
    /// and each of its pixels is a block of `b / 4` square. Below [`WALLS_FROM`] px a tile
    /// no wall is drawn, below [`SPRITES_FROM`] (or with symbols off) no sprite (a wall
    /// type with a map scene then draws nothing).
    ///
    /// RuneLite draws a type 9 with a map scene twice, at `size_y` in its wall pass and at
    /// `max(2, offset_y)` in its sprite pass; it is drawn once here, at `size_y`, as the
    /// other wall types.
    fn locs(&self, px: &mut [u32], z: usize) {
        let (n, b) = (self.n as i64, self.b as i64);
        if b < WALLS_FROM {
            return;
        }
        let (x0, y0, side) = (self.x0 as i64, self.y0 as i64, SIDE as i64);
        let clip = Clip { side: n * b, right: (side - x0).clamp(0, n) * b, top: (n - (side - y0).clamp(0, n)) * b };
        let sprites_drawn = self.symbols && b >= SPRITES_FROM;
        // Whether tiles `lo .. hi` (quarters of a tile, so a sprite's own width) meet the
        // chunk's `c0 .. c0 + n`.
        let meets = |lo: i64, hi: i64, c0: i64| lo < 4 * (c0 + n) && hi > 4 * c0;
        let mut sprites: Vec<(&Sprite, i64, i64, i64)> = Vec::new();
        for (dx, column) in self.area.regions.iter().enumerate() {
            for (dy, r) in column.iter().enumerate() {
                let Some(r) = r else { continue };
                for l in &r.locs {
                    let (x, y) = ((dx as i64 - 1) * side + i64::from(l.x), (dy as i64 - 1) * side + i64::from(l.y));
                    // Nothing a loc draws lies west of its tile or more than SCENE_TILES east,
                    // nor more than SCENE_TILES + 1 south of it: the rest cannot meet the chunk.
                    if !meets(4 * x, 4 * (x + SCENE_TILES), x0) || y >= y0 + n + SCENE_TILES + 1 {
                        continue;
                    }
                    let Some(info) = self.defs.loc(l.id) else { continue };
                    let size_y = i64::from(info.size_y);
                    let rows = match (l.kind, info.map_scene) {
                        (0..=3 | 9 | 10 | 11 | 22, Some(_)) if !sprites_drawn => continue,
                        (0..=3 | 9, Some(_)) => size_y,
                        (10 | 11 | 22, Some(_)) => i64::from(info.offset_y).max(2),
                        (0 | 2 | 3 | 9, None) => {
                            // The wall's own tile, x and y + size_y − 1.
                            let wy = y + size_y - 1;
                            if !meets(4 * x, 4 * x + 4, x0) || !meets(4 * wy, 4 * wy + 4, y0) || !on_layer(r, l, z) {
                                continue;
                            }
                            let rgb = if info.door { DOOR } else { WALL };
                            let (left, top) = ((x - x0) * b, (n + y0 - size_y - y) * b);
                            for poly in wall_shapes(l.kind, l.rotation).into_iter().flatten() {
                                fill(px, &clip, left, top, self.b, poly, rgb);
                            }
                            continue;
                        }
                        _ => continue,
                    };
                    let Some(s) = info.map_scene.and_then(|id| self.defs.scene(id)) else { continue };
                    // The sprite covers x .. x + w/4 and, from its top y + rows − 1, h/4 down
                    // (at b/4 px a sprite pixel, never more).
                    let top = 4 * (y + rows - 1);
                    if meets(4 * x, 4 * x + i64::from(s.width), x0) && meets(top - i64::from(s.height), top, y0) && on_layer(r, l, z) {
                        sprites.push((s, x, y, rows));
                    }
                }
            }
        }
        // The chunk's top in the region frame is (64 − y0 − n)·b.
        for (s, x, y, rows) in sprites {
            blit(px, &clip, (x - x0) * b, (n + y0 + 1 - rows - y) * b, s, b / 4);
        }
    }
}

/// Sets the pixels of the tile whose top-left pixel is `left`, `top` (at `b` px per tile)
/// whose centres `poly` holds to `rgb`, within `clip`.
fn fill(px: &mut [u32], clip: &Clip, left: i64, top: i64, b: usize, poly: &[(f32, f32)], rgb: u32) {
    let poly = half_px(poly, b);
    for j in 0..b {
        for i in 0..b {
            if let Some(o) = clip.index(left + i as i64, top + j as i64) {
                if contains(&poly, pixel_centre(i, j, b)) {
                    px[o] = OPAQUE | rgb;
                }
            }
        }
    }
}

/// Draws sprite `s` with its top-left at `left`, `top`, each pixel a `k`-square block,
/// within `clip`; its transparent pixels (0) leave what is there.
fn blit(px: &mut [u32], clip: &Clip, left: i64, top: i64, s: &Sprite, k: i64) {
    let (w, h) = (i64::from(s.width), i64::from(s.height));
    if k == 0 || left >= clip.right || top >= clip.side || left + w * k <= 0 || top + h * k <= clip.top {
        return;
    }
    for (idx, &argb) in s.argb.iter().enumerate() {
        if argb == 0 {
            continue;
        }
        let (i, j) = (idx as i64 % w, idx as i64 / w);
        for b in 0..k {
            for a in 0..k {
                if let Some(o) = clip.index(left + i * k + a, top + j * k + b) {
                    px[o] = OPAQUE | argb & 0xFF_FFFF;
                }
            }
        }
    }
}

/// `poly` (tile units from the south-west corner) in units of half a pixel at `b` px per
/// tile. Exact for vertices at quarters of a tile; the diagonal walls' irrational ones
/// are as near as f64 holds them, and no pixel centre lies on those edges.
fn half_px(poly: &[(f32, f32)], b: usize) -> Vec<(f64, f64)> {
    let s = 2.0 * b as f64;
    poly.iter().map(|&(x, y)| (f64::from(x) * s, f64::from(y) * s)).collect()
}

/// The centre of pixel `i` east, `j` down of a tile's top-left, in half pixels from its
/// south-west corner.
fn pixel_centre(i: usize, j: usize, b: usize) -> (f64, f64) {
    ((2 * i + 1) as f64, (2 * (b - j) - 1) as f64)
}

/// Whether convex polygon `poly` holds `pt`, a point on an edge counting as inside.
fn contains(poly: &[(f64, f64)], pt: (f64, f64)) -> bool {
    let (mut pos, mut neg) = (false, false);
    for (k, &(x0, y0)) in poly.iter().enumerate() {
        let (x1, y1) = poly[(k + 1) % poly.len()];
        let cross = (x1 - x0) * (pt.1 - y0) - (y1 - y0) * (pt.0 - x0);
        pos |= cross > 0.0;
        neg |= cross < 0.0;
    }
    !(pos && neg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shapes::area;
    use crate::testutil::{def_groups, locs, region_group, terrain, LOC_DOOR, LOC_SCENE, LOC_WALL};
    use crate::{decode_defs, decode_region, Loc, Tile, SIDE};

    /// Underlay 0's colour alone, overlay 0's and overlay 1's (see `testutil::def_groups`).
    const GREEN: u32 = 0x509F30;
    const BLUE: u32 = 0x1C4AAB;
    const TEXTURED: u32 = 0x8B512E;

    fn defs() -> Defs {
        decode_defs(&def_groups().groups()).unwrap()
    }

    fn region(rx: u8, ry: u8, tiles: &[(usize, usize, usize, Tile)]) -> Region {
        let (info, data) = region_group(&terrain(tiles), &locs(&[]));
        decode_region(rx, ry, &info, &data).unwrap()
    }

    /// Every tile of plane 0 with `underlay`.
    fn ground(rx: u8, ry: u8, underlay: u16) -> Region {
        let t = Tile { underlay: Some(underlay), ..Tile::default() };
        let tiles: Vec<_> = (0..SIDE * SIDE).map(|i| (0, i / SIDE, i % SIDE, t)).collect();
        region(rx, ry, &tiles)
    }

    fn under(u: u16) -> Tile {
        Tile { underlay: Some(u), ..Tile::default() }
    }

    fn over(o: u16, shape: u8, rotation: u8) -> Tile {
        Tile { overlay: Some(o), shape, rotation, ..Tile::default() }
    }

    fn key(floor: u8, bucket: u16, cx: u8, cy: u8) -> ChunkKey {
        ChunkKey { floor, rx: 50, ry: 50, bucket, cx, cy }
    }

    /// The pixel at column `x`, row `y` (0 = north) as `0xAARRGGBB`.
    fn px(img: &Image, x: u32, y: u32) -> u32 {
        let i = ((y * img.width + x) * 4) as usize;
        u32::from_be_bytes([img.rgba[i + 3], img.rgba[i], img.rgba[i + 1], img.rgba[i + 2]])
    }

    fn opaque(rgb: u32) -> u32 {
        0xFF00_0000 | rgb
    }

    /// The colour of tile `x`, `y` at its pixel (`i` east, `j` down) in a whole-region
    /// image at `b` px per tile.
    fn tile_px(img: &Image, b: u32, x: u32, y: u32, i: u32, j: u32) -> u32 {
        px(img, x * b + i, (63 - y) * b + j)
    }

    #[test]
    fn buckets_and_chunk_sizes() {
        assert_eq!((bucket_for(3.0), bucket_for(4.0), bucket_for(4.1), bucket_for(126.0), bucket_for(200.0)), (4, 4, 8, 128, 128));
        assert_eq!((bucket_for(0.3), bucket_for(1.0), bucket_for(1.05), bucket_for(2.0), bucket_for(2.1)), (1, 1, 2, 2, 4));
        assert_eq!(BUCKETS, [1, 2, 4, 8, 16, 32, 64, 128]);
        assert_eq!(BUCKETS.map(chunk_tiles), [64, 64, 64, 64, 32, 16, 8, 4]);
    }

    #[test]
    fn a_lone_underlay_tile_is_its_colour() {
        let r = region(50, 50, &[(0, 10, 20, under(0))]);
        let img = draw_chunk(&defs(), &Area::alone(&r), key(0, 8, 0, 0), true);
        assert_eq!((img.width, img.height, img.rgba.len()), (512, 512, 512 * 512 * 4));
        for y in 0..512 {
            for x in 0..512 {
                let inside = (80..88).contains(&x) && ((63 - 20) * 8..(64 - 20) * 8).contains(&y);
                let p = px(&img, x, y);
                if inside {
                    assert_eq!(p, opaque(GREEN), "{x}, {y}");
                } else {
                    assert_eq!(p >> 24, 0, "{x}, {y}");
                }
            }
        }
    }

    /// RuneLite's running sum covers 4 tiles west and south and 5 east and north (ruling
    /// P1: not the 11×11 box of the research summary).
    #[test]
    fn blend_reaches_five_tiles_into_the_neighbour() {
        let d = defs();
        let centre = ground(50, 50, 0);
        let other = ground(0, 0, 1);
        let alone = draw_chunk(&d, &Area::alone(&centre), key(0, 8, 0, 0), true);
        let at = |img: &Image, x| tile_px(img, 8, x, 30, 3, 3);
        assert_eq!((at(&alone, 63), at(&alone, 0)), (opaque(GREEN), opaque(GREEN)));

        let mut east = Area::alone(&centre);
        east.regions[2][1] = Some(&other);
        let east = draw_chunk(&d, &east, key(0, 8, 0, 0), true);
        assert_ne!(at(&east, 63), opaque(GREEN));
        assert_ne!(at(&east, 59), opaque(GREEN));
        assert_eq!(at(&east, 58), opaque(GREEN));

        let mut west = Area::alone(&centre);
        west.regions[0][1] = Some(&other);
        let west = draw_chunk(&d, &west, key(0, 8, 0, 0), true);
        assert_ne!(at(&west, 3), opaque(GREEN));
        assert_eq!(at(&west, 4), opaque(GREEN));

        // North and south as east and west, by a column of tiles.
        let at = |img: &Image, y| tile_px(img, 8, 30, y, 3, 3);
        let mut north = Area::alone(&centre);
        north.regions[1][2] = Some(&other);
        let north = draw_chunk(&d, &north, key(0, 8, 0, 0), true);
        assert_ne!(at(&north, 59), opaque(GREEN));
        assert_eq!(at(&north, 58), opaque(GREEN));
        let mut south = Area::alone(&centre);
        south.regions[1][0] = Some(&other);
        let south = draw_chunk(&d, &south, key(0, 8, 0, 0), true);
        assert_ne!(at(&south, 3), opaque(GREEN));
        assert_eq!(at(&south, 4), opaque(GREEN));

        // A diagonal neighbour counts too: the corner tile reaches it.
        let mut corner = Area::alone(&centre);
        corner.regions[2][2] = Some(&other);
        let corner = draw_chunk(&d, &corner, key(0, 8, 0, 0), true);
        assert_ne!(tile_px(&corner, 8, 63, 63, 3, 3), opaque(GREEN));
        assert_eq!(tile_px(&corner, 8, 63, 58, 3, 3), opaque(GREEN));
    }

    /// Two underlays blending, worked by hand from RuneLite's Java (`calculateHsl`, then
    /// `MapImageDumper`'s sums). 0x50A030: hue 32, mult 112, sat 137, light 104 →
    /// 32 × 256 / 112 = 73. 0x806040: s = 1/3, l = 0.375, mult (int) (s × l × 512) = 64,
    /// h = 0.5 / 6, hue (int) (64 × h) = 5, sat 85, light 96 → 5 × 256 / 64 = 20.
    /// Each tile's window holds both: hue (73 + 20) / 2 = 46, sat (137 + 85) / 2 = 111,
    /// light (104 + 96) / 2 = 100. HSL (46, 111, 100): chroma 0.78125 × 111/256, sector
    /// 1, r = 136.6, g = 143.4, b = 56.6 → 0x888F38. (Summing hues and multipliers
    /// instead would give hue (32 + 5) × 256 / 176 = 53, another colour.)
    #[test]
    fn two_underlays_blend_as_runelite() {
        let r = region(50, 50, &[(0, 10, 10, under(0)), (0, 11, 10, under(1))]);
        let img = draw_chunk(&defs(), &Area::alone(&r), key(0, 8, 0, 0), true);
        assert_eq!(tile_px(&img, 8, 10, 10, 0, 0), opaque(0x888F38));
        assert_eq!(tile_px(&img, 8, 11, 10, 7, 7), opaque(0x888F38));
        assert_ne!(crate::hsl_to_rgb_full(53, 111, 100), 0x888F38);
    }

    #[test]
    fn overlay_shapes_cover_their_polygons() {
        let d = defs();
        for shape in 1..=11u8 {
            for rotation in 0..4u8 {
                let r = region(50, 50, &[(0, 5, 5, over(0, shape, rotation))]);
                let img = draw_chunk(&d, &Area::alone(&r), key(0, 16, 0, 0), true);
                assert_eq!(img.width, 32 * 16);
                let lit = img.rgba.chunks(4).filter(|p| p == &[0x1C, 0x4A, 0xAB, 255]).count();
                let others = img.rgba.chunks(4).filter(|p| p[3] != 0).count() - lit;
                let want = area(overlay_polygon(shape, rotation).unwrap()) * 256.0;
                assert!(want <= lit as f32 && lit as f32 <= want + 16.0, "shape {shape} rotation {rotation}: {lit} pixels for {want}");
                assert_eq!(others, 0);
            }
        }
        let r = region(50, 50, &[(0, 0, 31, over(0, 1, 0))]);
        let img = draw_chunk(&d, &Area::alone(&r), key(0, 16, 0, 0), true);
        // Tile (0, 31) is the chunk's north-west tile: rows 0 to 15.
        assert_eq!(px(&img, 0, 15), opaque(BLUE), "south-west pixel");
        assert_eq!(px(&img, 15, 0) >> 24, 0, "north-east pixel");
    }

    #[test]
    fn rotation_turns_clockwise() {
        let d = defs();
        // (lit corner, unlit corner) per rotation, as (column, row) in the tile at 16 px.
        let (sw, se, ne, nw) = ((0, 15), (15, 15), (15, 0), (0, 0));
        for (rotation, lit, unlit) in [(0, sw, ne), (1, nw, se), (2, ne, sw), (3, se, nw)] {
            let r = region(50, 50, &[(0, 0, 31, over(0, 1, rotation))]);
            let img = draw_chunk(&d, &Area::alone(&r), key(0, 16, 0, 0), true);
            assert_eq!(px(&img, lit.0, lit.1), opaque(BLUE), "rotation {rotation}");
            assert_eq!(px(&img, unlit.0, unlit.1) >> 24, 0, "rotation {rotation}");
        }
    }

    #[test]
    fn bridge_and_hidden_and_visible_below() {
        let d = defs();
        let bridge = Tile { settings: 2, ..over(1, 0, 0) };
        let hidden = Tile { settings: 16, ..under(0) };
        let shown_below = Tile { settings: 8, ..over(0, 0, 0) };
        let r = region(50, 50, &[(0, 1, 1, under(0)), (1, 1, 1, bridge), (0, 2, 2, hidden), (0, 3, 3, under(0)), (1, 3, 3, shown_below), (0, 4, 4, under(0))]);
        let img = draw_chunk(&d, &Area::alone(&r), key(0, 8, 0, 0), true);
        let at = |x, y| tile_px(&img, 8, x, y, 4, 4);
        assert_eq!(at(1, 1), opaque(TEXTURED), "a bridge shows plane 1 on floor 0");
        assert_eq!(at(2, 2) >> 24, 0, "settings 16 hides the tile");
        assert_eq!(at(3, 3), opaque(BLUE), "settings 8 on plane 1 shows it on floor 0");
        assert_eq!(at(4, 4) >> 24, 255);

        // A bridge's plane-1 part with a partial overlay lies over plane 0.
        let half = Tile { settings: 2, ..over(0, 1, 0) };
        let r = region(50, 50, &[(0, 1, 1, under(1)), (1, 1, 1, half)]);
        let img = draw_chunk(&d, &Area::alone(&r), key(0, 8, 0, 0), true);
        assert_eq!(tile_px(&img, 8, 1, 1, 0, 7), opaque(BLUE));
        assert_eq!(tile_px(&img, 8, 1, 1, 7, 0), opaque(0x7F5E40), "plane 0's underlay 1 under the bridge");
    }

    #[test]
    fn upper_floor_over_halved_lower_floor() {
        let d = defs();
        let r = region(50, 50, &[(0, 0, 0, under(0)), (0, 1, 0, over(1, 0, 0)), (0, 2, 0, Tile { underlay: Some(1), ..over(0, 3, 1) }), (0, 3, 0, under(1)), (1, 5, 5, over(0, 0, 0))]);
        let a = Area::alone(&r);
        let (lower, upper) = (draw_chunk(&d, &a, key(0, 8, 0, 0), true), draw_chunk(&d, &a, key(1, 8, 0, 0), true));
        let mut seen = 0;
        for y in 0..512 {
            for x in 0..512 {
                let (l, u) = (px(&lower, x, y), px(&upper, x, y));
                if (40..48).contains(&x) && ((63 - 5) * 8..(64 - 5) * 8).contains(&y) {
                    assert_eq!(u, opaque(BLUE));
                } else if l >> 24 == 0 {
                    assert_eq!(u, 0, "{x}, {y}");
                } else {
                    assert_eq!(u, 0xFF00_0000 | (l >> 1 & 0x7F_7F7F), "{x}, {y}");
                    seen += 1;
                }
            }
        }
        assert_eq!(seen, 4 * 64);
    }

    #[test]
    fn chunk_geometry_north_up() {
        let d = defs();
        let r = region(50, 50, &[(0, 0, 63, under(0)), (0, 3, 60, over(0, 0, 0)), (0, 4, 63, under(0)), (0, 0, 59, under(0))]);
        let img = draw_chunk(&d, &Area::alone(&r), key(0, 128, 0, 15), true);
        assert_eq!((img.width, img.height), (512, 512));
        for y in 0..512 {
            for x in 0..512 {
                let want = match (x / 128, y / 128) {
                    (0, 0) => opaque(GREEN),
                    (3, 3) => opaque(BLUE),
                    _ => 0,
                };
                assert_eq!(px(&img, x, y), want, "{x}, {y}");
            }
        }
    }

    /// Keys outside what the map asks for draw what they cover, or nothing; no panic.
    #[test]
    fn odd_keys_do_not_panic() {
        let d = defs();
        let r = ground(50, 50, 0);
        let a = Area::alone(&r);
        // Buckets are held to 1 ..= CHUNK_PX: a side is never past CHUNK_PX.
        let zero = draw_chunk(&d, &a, key(0, 0, 0, 0), true);
        assert_eq!((zero.width, px(&zero, 0, 0)), (64, opaque(GREEN)));
        for bucket in [513, 4096, u16::MAX] {
            let big = draw_chunk(&d, &a, key(0, bucket, 0, 0), true);
            assert_eq!((big.width, big.height, big.rgba.len()), (512, 512, 512 * 512 * 4), "bucket {bucket}");
            assert_eq!(px(&big, 0, 0), opaque(GREEN));
        }
        let far = draw_chunk(&d, &a, key(9, 128, 255, 255), true);
        assert_eq!((far.width, far.rgba.iter().filter(|&&b| b != 0).count()), (512, 0));
        let odd = draw_chunk(&d, &a, key(0, 5, 0, 0), true);
        assert_eq!(px(&odd, 0, 0), opaque(GREEN));
        let none = Area { regions: [[None; 3]; 3] };
        assert!(draw_chunk(&d, &none, key(0, 4, 0, 0), true).rgba.iter().all(|&b| b == 0));
    }

    const WALL: u32 = 0xEEEEEE;
    const DOOR: u32 = 0xEE0000;
    /// The map scene sprite's colour (see `testutil::def_groups`).
    const RING: u32 = 0x30A030;

    /// A region with no ground and `placed` locs.
    fn with_locs(rx: u8, ry: u8, tiles: &[(usize, usize, usize, Tile)], placed: &[Loc]) -> Region {
        let (info, data) = region_group(&terrain(tiles), &locs(placed));
        decode_region(rx, ry, &info, &data).unwrap()
    }

    fn loc(id: u32, kind: u8, rotation: u8, x: u8, y: u8) -> Loc {
        Loc { id, kind, rotation, plane: 0, x, y }
    }

    /// The pixels with colour `rgb`.
    fn count(img: &Image, rgb: u32) -> usize {
        let [_, r, g, b] = rgb.to_be_bytes();
        img.rgba.chunks(4).filter(|p| p == &[r, g, b, 255]).count()
    }

    /// Draws `placed` alone on floor 0 at `bucket`, chunk (0, 0).
    fn draw_locs(bucket: u16, placed: &[Loc]) -> Image {
        draw_chunk(&defs(), &Area::alone(&with_locs(50, 50, &[], placed)), key(0, bucket, 0, 0), true)
    }

    #[test]
    fn wall_is_a_quarter_tile_at_every_bucket() {
        for b in [4u32, 32, 128] {
            // Tile (1, 1): columns b .. 2b, rows (n − 2)·b .. (n − 1)·b.
            let img = draw_locs(b as u16, &[loc(1, 0, 0, 1, 1)]);
            let top = (img.width / b - 2) * b;
            for j in 0..b {
                for i in 0..b / 4 {
                    assert_eq!(px(&img, b + i, top + j), opaque(WALL), "bucket {b}: {i}, {j}");
                }
                assert_eq!(px(&img, b + b / 4, top + j), 0, "bucket {b}: column {}", b / 4);
            }
            assert_eq!(count(&img, WALL) as u32, b / 4 * b, "bucket {b}");
            assert_eq!(img.rgba.chunks(4).filter(|p| p[3] != 0).count() as u32, b / 4 * b);
        }
        // Each rotation's edge: W, N, E, S, at 32 px (tile (1, 1) of a 16-tile chunk).
        for (rotation, (i, j)) in [(0, (0, 16)), (1, (16, 0)), (2, (31, 16)), (3, (16, 31))] {
            let img = draw_locs(32, &[loc(1, 0, rotation, 1, 1)]);
            assert_eq!(tile_px16(&img, i, j), opaque(WALL), "rotation {rotation}");
            assert_eq!(tile_px16(&img, 31 - i, 31 - j), 0, "rotation {rotation}");
        }
        // Unknown loc types and loc ids draw nothing.
        let img = draw_locs(32, &[loc(1, 30, 0, 1, 1), loc(1, 63, 0, 2, 2), loc(9, 0, 0, 3, 3)]);
        assert!(img.rgba.iter().all(|&b| b == 0));
    }

    /// Pixel `i`, `j` of tile (1, 1) in a 32-px chunk (0, 0).
    fn tile_px16(img: &Image, i: u32, j: u32) -> u32 {
        px(img, 32 + i, 14 * 32 + j)
    }

    #[test]
    fn corner_wall_and_dot_by_rotation() {
        let img = draw_locs(32, &[loc(1, 2, 1, 1, 1)]);
        assert_eq!(count(&img, WALL), 2 * 8 * 32 - 64);
        for j in 0..32 {
            for i in 0..32 {
                let lit = j < 8 || i >= 24;
                assert_eq!(tile_px16(&img, i, j), if lit { opaque(WALL) } else { 0 }, "{i}, {j}");
            }
        }
        // Type 2 per rotation: W+N, N+E, E+S, S+W, by the corner pixel of the two edges
        // and the opposite one.
        for (rotation, (i, j)) in [(0, (0, 0)), (1, (31, 0)), (2, (31, 31)), (3, (0, 31))] {
            let img = draw_locs(32, &[loc(1, 2, rotation, 1, 1)]);
            assert_eq!(count(&img, WALL), 448, "rotation {rotation}");
            assert_eq!(tile_px16(&img, i, j), opaque(WALL), "rotation {rotation}");
            assert_eq!(tile_px16(&img, 31 - i, 31 - j), 0, "rotation {rotation}");
        }
        let img = draw_locs(32, &[loc(1, 3, 2, 1, 1)]);
        assert_eq!(count(&img, WALL), 64);
        for j in 24..32 {
            for i in 24..32 {
                assert_eq!(tile_px16(&img, i, j), opaque(WALL), "{i}, {j}");
            }
        }
        // Type 3 per rotation: NW, NE, SE, SW.
        for (rotation, (i, j)) in [(0, (0, 0)), (1, (31, 0)), (2, (31, 31)), (3, (0, 31))] {
            let img = draw_locs(32, &[loc(1, 3, rotation, 1, 1)]);
            assert_eq!((count(&img, WALL), tile_px16(&img, i, j)), (64, opaque(WALL)), "rotation {rotation}");
        }
    }

    #[test]
    fn diagonal_wall_is_a_clean_band() {
        // Tile (1, 1) of an 8-tile chunk at 64 px: columns 64 .. 128, rows 384 .. 448.
        for rotation in 0..4u8 {
            let img = draw_locs(64, &[loc(1, 9, rotation, 1, 1)]);
            let mut lit = 0;
            for j in 0..64u32 {
                for i in 0..64u32 {
                    let (x, y) = ((f64::from(i) + 0.5) / 64.0, (64.0 - f64::from(j) - 0.5) / 64.0);
                    // SW–NE for rotations 0 and 2, NW–SE for 1 and 3.
                    let across = if rotation % 2 == 0 { x - y } else { x + y - 1.0 };
                    let want = across.abs() / std::f64::consts::SQRT_2 <= 0.125;
                    lit += usize::from(want);
                    assert_eq!(px(&img, 64 + i, 384 + j), if want { opaque(WALL) } else { 0 }, "rotation {rotation}: {i}, {j}");
                }
            }
            assert_eq!(count(&img, WALL), lit);
        }
        // At 4 px it is the tile's diagonal, one pixel wide.
        let img = draw_locs(4, &[loc(1, 9, 0, 0, 0)]);
        assert_eq!(count(&img, WALL), 4);
        assert_eq!((px(&img, 0, 255), px(&img, 3, 252)), (opaque(WALL), opaque(WALL)));
    }

    #[test]
    fn door_is_red() {
        let img = draw_locs(32, &[loc(2, 0, 0, 1, 1)]);
        assert_eq!((count(&img, DOOR), count(&img, WALL)), (8 * 32, 0));
        assert_eq!(tile_px16(&img, 0, 0), opaque(DOOR));
    }

    /// The ring sprite (4×4, the middle 2×2 clear) as it should be at `scale` with its
    /// top-left at `x`, `y`: every sprite pixel a block of `scale`², nothing else drawn.
    fn assert_ring(img: &Image, x: u32, y: u32, scale: u32) {
        for j in 0..4 {
            for i in 0..4 {
                let want = if (1..3).contains(&i) && (1..3).contains(&j) { 0 } else { opaque(RING) };
                for b in 0..scale {
                    for a in 0..scale {
                        assert_eq!(px(img, x + i * scale + a, y + j * scale + b), want, "sprite pixel {i}, {j}");
                    }
                }
            }
        }
        assert_eq!(count(img, RING) as u32, 12 * scale * scale);
        assert_eq!(img.rgba.chunks(4).filter(|p| p[3] != 0).count(), count(img, RING));
    }

    /// RuneLite's position: x = localX·b, y = (64 − max(2, offset_y) − localY)·b + b in
    /// the region; loc 3 has offset_y 0, so tile (10, 20) at 16 px puts the sprite at
    /// region (160, 688), chunk (160, 688 − 512).
    #[test]
    fn map_scene_is_pixel_sharp_at_integer_scale() {
        let img = draw_locs(16, &[loc(3, 10, 0, 10, 20)]);
        assert_ring(&img, 160, 176, 4);
        for kind in [11, 22] {
            assert_ring(&draw_locs(16, &[loc(3, kind, 0, 10, 20)]), 160, 176, 4);
        }
        // At 8 px (the fewest it is drawn at) each sprite pixel is 2 px square.
        assert_ring(&draw_locs(8, &[loc(3, 10, 0, 10, 20)]), 80, (64 - 2 - 20) * 8 + 8, 2);
        // At 4 px and fewer (a screen showing 4 px a tile or fewer) no sprite, nor for a
        // wall type with a map scene.
        for b in [1, 2, 4] {
            for kind in [0, 10, 22] {
                assert!(draw_locs(b, &[loc(3, kind, 0, 10, 20)]).rgba.iter().all(|&v| v == 0), "bucket {b}, type {kind}");
            }
        }
        // Types 4 to 8 draw no sprite.
        assert!(draw_locs(16, &[loc(3, 4, 0, 10, 20)]).rgba.iter().all(|&b| b == 0));
    }

    /// With symbols off no map scene sprite is drawn at any bucket, nor the line of a
    /// wall type with a map scene; ground, walls and doors are drawn as with them on.
    #[test]
    fn symbols_off_draws_no_sprites() {
        let ground: Vec<_> = (0..SIDE * SIDE).map(|i| (0, i / SIDE, i % SIDE, under(0))).collect();
        let scenes = [loc(3, 10, 0, 2, 2), loc(3, 22, 0, 1, 3), loc(3, 0, 0, 3, 0)];
        let plain = [loc(1, 0, 0, 1, 1), loc(1, 9, 0, 5, 5), loc(2, 0, 0, 40, 40)];
        let all: Vec<Loc> = scenes.iter().chain(&plain).copied().collect();
        let (with, without) = (with_locs(50, 50, &ground, &all), with_locs(50, 50, &ground, &plain));
        for b in BUCKETS {
            let on = draw_chunk(&defs(), &Area::alone(&with), key(0, b, 0, 0), true);
            let off = draw_chunk(&defs(), &Area::alone(&with), key(0, b, 0, 0), false);
            assert_eq!(count(&off, RING), 0, "bucket {b}: no sprite");
            assert_eq!(off, draw_chunk(&defs(), &Area::alone(&without), key(0, b, 0, 0), true), "bucket {b}: the rest unchanged");
            assert_eq!(count(&on, RING) > 0, b >= 8, "bucket {b}: symbols on draw sprites from 8 px");
        }
    }

    /// Zoomed far out (1 and 2 px a tile) a chunk is the whole region: its ground drawn,
    /// no map scene sprite (a speck); walls a pixel wide at 2 px, left out at 1 px (a
    /// quarter of a tile rounds to nothing there).
    #[test]
    fn far_buckets_draw_ground_and_no_sprites() {
        let ground: Vec<_> = (0..SIDE * SIDE).map(|i| (0, i / SIDE, i % SIDE, under(0))).collect();
        let placed = [loc(3, 10, 0, 10, 20), loc(3, 0, 0, 30, 30), loc(1, 0, 0, 1, 1), loc(1, 9, 0, 5, 5), loc(2, 0, 0, 40, 40)];
        let r = with_locs(50, 50, &ground, &placed);
        for b in [1u32, 2] {
            let img = draw_chunk(&defs(), &Area::alone(&r), key(0, b as u16, 0, 0), true);
            assert_eq!((img.width, img.height), (64 * b, 64 * b), "bucket {b}: the whole region");
            assert_eq!(count(&img, RING), 0, "bucket {b}: no sprite");
            assert!(img.rgba.chunks(4).all(|p| p[3] == 255), "bucket {b}: every pixel drawn");
            // The wall-type loc with a map scene (30, 30) draws neither sprite nor line.
            assert_eq!(tile_px(&img, b, 30, 30, 0, 0), opaque(GREEN), "bucket {b}");
            let walls = count(&img, WALL) + count(&img, DOOR);
            assert_eq!(count(&img, GREEN) + walls, (64 * b * 64 * b) as usize, "bucket {b}: the rest is ground");
            if b == 1 {
                assert_eq!(walls, 0, "1 px: no walls or doors");
            } else {
                // A west wall a pixel wide (2 rows), a diagonal 2 px, a door a pixel wide.
                assert_eq!((count(&img, WALL), count(&img, DOOR)), (4, 2));
                assert_eq!((tile_px(&img, 2, 1, 1, 0, 0), tile_px(&img, 2, 1, 1, 1, 0)), (opaque(WALL), opaque(GREEN)));
                assert_eq!(tile_px(&img, 2, 40, 40, 0, 1), opaque(DOOR));
            }
        }
    }

    /// A wall type with a map scene draws its sprite at the walls' anchor, `y = (64 −
    /// size_y − localY)·b + b`, and no line.
    #[test]
    fn wall_with_map_scene_draws_sprite_not_line() {
        for kind in [0, 1, 2, 3, 9] {
            let img = draw_locs(16, &[loc(3, kind, 0, 10, 20)]);
            assert_eq!(count(&img, WALL), 0, "type {kind}");
            assert_ring(&img, 160, (64 - 1 - 20) * 16 + 16 - 512, 4);
        }
        // Type 1 without a map scene draws nothing.
        assert!(draw_locs(16, &[loc(1, 1, 0, 10, 20)]).rgba.iter().all(|&b| b == 0));
    }

    /// Ruling P10: an 8×8 sprite at 128 px is two tiles wide, so one anchored a tile west
    /// of the chunk (in the west neighbour) reaches a tile into it.
    #[test]
    fn sprite_from_the_next_tile_over_the_chunk_edge_is_drawn() {
        let mut owned = def_groups();
        let frame = osrs_js5::SpriteFrame { offset_x: 0, offset_y: 0, width: 8, height: 8, indices: vec![1; 64], alpha: None };
        owned.scenes = osrs_js5::testutil::sprite_group(8, 8, &[RING], &[frame]);
        let d = decode_defs(&owned.groups()).unwrap();
        let centre = with_locs(50, 50, &[], &[]);
        let west = with_locs(49, 50, &[], &[loc(3, 10, 0, 63, 1)]);
        let mut area = Area::alone(&centre);
        area.regions[0][1] = Some(&west);
        let img = draw_chunk(&d, &area, key(0, 128, 0, 0), true);
        // y = (4 + 0 + 1 − 2 − 1)·128 = 256 in the chunk; x = −128.
        for y in (0..512).step_by(8) {
            for x in (0..512).step_by(8) {
                let want = if x < 128 && y >= 256 { opaque(RING) } else { 0 };
                assert_eq!(px(&img, x, y), want, "{x}, {y}");
            }
        }
        assert_eq!(count(&img, RING), 128 * 256);
        assert!(draw_chunk(&d, &Area::alone(&centre), key(0, 128, 0, 0), true).rgba.iter().all(|&b| b == 0));
        // The centre's own loc a tile west of chunk (1, 0) likewise.
        let own = with_locs(50, 50, &[], &[loc(3, 10, 0, 3, 1)]);
        let img = draw_chunk(&d, &Area::alone(&own), key(0, 128, 1, 0), true);
        assert_eq!((count(&img, RING), px(&img, 127, 256), px(&img, 128, 256)), (128 * 256, opaque(RING), 0));
    }

    /// The test definitions with an 8×8 map scene all [`RING`], and two more locs with it:
    /// 4 with offset_y 10 and 5 with size_y 6.
    fn tall_defs() -> Defs {
        let mut owned = def_groups();
        let frame = osrs_js5::SpriteFrame { offset_x: 0, offset_y: 0, width: 8, height: 8, indices: vec![1; 64], alpha: None };
        owned.scenes = osrs_js5::testutil::sprite_group(8, 8, &[RING], &[frame]);
        let rising: &[u8] = &[68, 0, 0, 72, 0, 10, 0];
        let tall: &[u8] = &[68, 0, 0, 15, 6, 0];
        owned.config.groups[2].files = vec![1, 2, 3, 4, 5];
        owned.locs = osrs_js5::testutil::group(&[LOC_WALL, LOC_DOOR, LOC_SCENE, rising, tall], 1);
        let d = decode_defs(&owned.groups()).unwrap();
        assert_eq!((d.loc(4).unwrap().offset_y, d.loc(5).unwrap().size_y), (10, 6));
        d
    }

    /// Chunks `cxs` × `cys` of `area`'s centre at `bucket`, put together (west to east,
    /// north to south) into one picture.
    fn assemble(d: &Defs, area: &Area, bucket: u16, cxs: std::ops::Range<u8>, cys: std::ops::Range<u8>) -> Image {
        let side = u32::from(chunk_tiles(bucket)) * u32::from(bucket);
        let (w, h) = (side * cxs.len() as u32, side * cys.len() as u32);
        let mut out = Image { width: w, height: h, rgba: vec![0; (w * h * 4) as usize] };
        for cx in cxs.clone() {
            for cy in cys.clone() {
                let c = draw_chunk(d, area, key(0, bucket, cx, cy), true);
                let (left, top) = (u32::from(cx - cxs.start) * side, u32::from(cys.end - 1 - cy) * side);
                for y in 0..side {
                    let (from, to) = ((y * side * 4) as usize, (((top + y) * w + left) * 4) as usize);
                    out.rgba[to..to + (side * 4) as usize].copy_from_slice(&c.rgba[from..from + (side * 4) as usize]);
                }
            }
        }
        out
    }

    /// A map scene is the same picture at every bucket it is drawn at, scaled: chosen for a
    /// chunk by the tiles its sprite covers, not by its loc's tile, so one anchored far
    /// from its loc (offset_y 10, size_y 6), or reaching in from a neighbour (south, west,
    /// north), is neither dropped nor cut at a chunk's edge.
    #[test]
    fn map_scenes_are_the_same_at_every_bucket() {
        let d = tall_defs();
        let centre = with_locs(50, 50, &[], &[loc(4, 10, 0, 10, 20), loc(5, 0, 0, 30, 40), loc(3, 22, 0, 50, 50), loc(4, 11, 0, 3, 0)]);
        let (south, west, north) = (with_locs(50, 49, &[], &[loc(4, 10, 0, 5, 60)]), with_locs(49, 50, &[], &[loc(3, 10, 0, 63, 30)]), with_locs(50, 51, &[], &[loc(3, 10, 0, 40, 0)]));
        let mut area = Area::alone(&centre);
        (area.regions[1][0], area.regions[0][1], area.regions[1][2]) = (Some(&south), Some(&west), Some(&north));
        // Four whole 8×8 sprites, one from the south, half of the west's and the north's.
        let sprite_px = 5 * 64 + 2 * 32;
        let fine: Vec<Image> = (0..256u32)
            .map(|k| draw_chunk(&d, &area, key(0, 128, (k % 16) as u8, (k / 16) as u8), true))
            .collect();
        assert_eq!(fine.iter().map(|c| count(c, RING)).sum::<usize>(), sprite_px * 32 * 32, "every sprite pixel at 128 px");
        for b in [8u16, 16, 32] {
            let chunks = (64 / chunk_tiles(b)) as u8;
            let whole = assemble(&d, &area, b, 0..chunks, 0..chunks);
            let scale = u32::from(b) / 4;
            assert_eq!(count(&whole, RING), sprite_px * (scale * scale) as usize, "bucket {b}");
            // Each pixel at `b` is a block of 128 / b square at 128 px.
            let f = 128 / u32::from(b);
            for (k, c) in fine.iter().enumerate() {
                let (cx, cy) = (k as u32 % 16, k as u32 / 16);
                let (left, top) = (cx * 4 * u32::from(b), (60 - cy * 4) * u32::from(b));
                for y in (f / 2..512).step_by(f as usize) {
                    for x in (f / 2..512).step_by(f as usize) {
                        assert_eq!(px(c, x, y), px(&whole, left + x / f, top + y / f), "bucket {b}, chunk ({cx}, {cy}), {x}, {y}");
                    }
                }
            }
        }
    }

    /// What a chunk's drawing reads past its edges: the blend's 5 tiles; with sprites a
    /// 64-px sprite's 16 tiles east of its loc (so read 16 west), 17 below its anchor (read
    /// north) and any number north of its loc (read south without bound).
    #[test]
    fn chunk_reach_covers_the_blend_and_sprites() {
        assert_eq!((chunk_reach(4, true), chunk_reach(128, false)), ([5; 4], [5; 4]));
        assert_eq!(chunk_reach(8, true), [16, 5, i64::MAX, 17]);
    }

    /// A sprite anchored 9 tiles north of its loc (offset_y 10), its loc 4 tiles south of
    /// the region in the south neighbour, is drawn in the chunk it lands on.
    #[test]
    fn map_scene_rising_from_the_south_lands_in_its_chunk() {
        let d = tall_defs();
        let centre = with_locs(50, 50, &[], &[]);
        let south = with_locs(50, 49, &[], &[loc(4, 10, 0, 10, 60)]);
        let mut area = Area::alone(&centre);
        area.regions[1][0] = Some(&south);
        // Its top at y = −4 + 10 − 1 = 5 (tiles 3 and 4): row (n − 5)·b; column 10·b.
        for (b, cx) in [(16u16, 0u8), (32, 0)] {
            let img = draw_chunk(&d, &area, key(0, b, cx, 0), true);
            let (n, b32) = (u32::from(chunk_tiles(b)), u32::from(b));
            let (left, top, side) = (10 * b32, (n - 5) * b32, 2 * b32);
            assert_eq!(count(&img, RING), (side * side) as usize, "bucket {b}");
            assert_eq!((px(&img, left, top), px(&img, left + side - 1, top + side - 1)), (opaque(RING), opaque(RING)), "bucket {b}");
        }
    }

    /// At 128 px (4-tile chunks) a sprite 9 tiles north of its loc that crosses a chunk
    /// edge both ways is drawn whole across the four chunks.
    #[test]
    fn map_scene_crossing_chunk_edges_is_whole() {
        let d = tall_defs();
        let centre = with_locs(50, 50, &[], &[loc(4, 10, 0, 3, 0)]);
        // Tiles x 3..5, y 7..9; chunks x 0..2, y 1..3, the picture's top at y = 12.
        let img = assemble(&d, &Area::alone(&centre), 128, 0..2, 1..3);
        assert_eq!(count(&img, RING), 256 * 256);
        for y in 384..640 {
            for x in 384..640 {
                assert_eq!(px(&img, x, y), opaque(RING), "{x}, {y}");
            }
        }
    }

    /// Locs follow the tiles' floor rule: a plane-1 wall on a tile whose plane 1 has
    /// settings bit 8 shows on floor 0, at full colour; without it, only on floor 1. A
    /// floor-0 wall seen from floor 1 is halved like its ground.
    #[test]
    fn pushed_down_locs_show_on_the_floor_below() {
        let d = defs();
        let upper = Loc { plane: 1, ..loc(1, 0, 0, 1, 1) };
        let shown_below = Tile { settings: 8, ..Tile::default() };
        let r = with_locs(50, 50, &[(1, 1, 1, shown_below)], &[upper]);
        let img = draw_chunk(&d, &Area::alone(&r), key(0, 32, 0, 0), true);
        assert_eq!((count(&img, WALL), tile_px16(&img, 0, 0)), (8 * 32, opaque(WALL)));

        let r = with_locs(50, 50, &[], &[upper]);
        assert_eq!(count(&draw_chunk(&d, &Area::alone(&r), key(0, 32, 0, 0), true), WALL), 0);
        assert_eq!(count(&draw_chunk(&d, &Area::alone(&r), key(1, 32, 0, 0), true), WALL), 8 * 32);

        let r = with_locs(50, 50, &[], &[loc(1, 0, 0, 1, 1), Loc { plane: 0, ..loc(3, 10, 0, 10, 10) }]);
        let img = draw_chunk(&d, &Area::alone(&r), key(1, 32, 0, 0), true);
        assert_eq!((count(&img, WALL), count(&img, 0x777777)), (0, 8 * 32));
        assert_eq!(count(&img, RING >> 1 & 0x7F_7F7F), 12 * 64);

        // Settings 16 on the loc's tile hides it; a bridge (plane 1 bit 2) draws the
        // plane-1 loc on floor 0.
        let hidden = Tile { settings: 16, ..Tile::default() };
        let r = with_locs(50, 50, &[(0, 1, 1, hidden)], &[loc(1, 0, 0, 1, 1)]);
        assert_eq!(count(&draw_chunk(&d, &Area::alone(&r), key(0, 32, 0, 0), true), WALL), 0);
        let bridge = Tile { settings: 2, ..Tile::default() };
        let r = with_locs(50, 50, &[(1, 1, 1, bridge)], &[upper]);
        assert_eq!(count(&draw_chunk(&d, &Area::alone(&r), key(0, 32, 0, 0), true), WALL), 8 * 32);
    }

    /// Draws region 50_50's floor 0 (ground, walls, doors and map scenes) from the newest
    /// cache on OpenRS2, with its eight neighbours, at 4 px per tile, and the castle's
    /// south-west corner (tiles x 0 to 13, y 18 to 31) at 40 px. The pictures are written
    /// only to the paths in `OSRS_MAP_PNG` (4 px) and `OSRS_MAP_WALLS_PNG` (40 px):
    /// nothing is saved by default.
    #[test]
    #[ignore = "downloads from archive.openrs2.org"]
    fn live_region_50_50_draws() {
        use osrs_js5::RefTable;
        let o = osrs_js5::OpenRs2::new();
        let cache = osrs_js5::latest_cache(&o.caches_json().unwrap()).unwrap();
        let table = |archive| RefTable::parse(&o.reference_table(cache.id, archive).unwrap()).unwrap();
        let (config, sprites, textures, maps) = (table(2), table(8), table(9), table(5));
        let get = |archive, t: &RefTable, group| o.group(cache.id, archive, t.group(group).unwrap()).unwrap();
        // Config groups 1, 4 and 6: underlays, overlays, locs.
        let (underlays, overlays, loc_defs) = (get(2, &config, 1), get(2, &config, 4), get(2, &config, 6));
        let texture_bytes = get(9, &textures, 0);
        let scenes = get(8, &sprites, sprites.find(osrs_js5::djb2("mapscene")).unwrap());
        let g = crate::DefGroups {
            config: &config,
            underlays: &underlays,
            overlays: &overlays,
            locs: &loc_defs,
            textures: (textures.group(0).unwrap(), &texture_bytes),
            scenes: &scenes,
        };
        let d = decode_defs(&g).unwrap();
        let fetch = |rx: u8, ry: u8| {
            let info = maps.group(crate::region_id(rx, ry))?;
            let data = osrs_js5::decode_container(&o.raw_group_by_checksum(5, info).unwrap()).unwrap();
            Some(decode_region(rx, ry, info, &data).unwrap())
        };
        let regions: Vec<Vec<Option<Region>>> = (0..3).map(|dx| (0..3).map(|dy| fetch(49 + dx, 49 + dy)).collect()).collect();
        let mut area = Area { regions: [[None; 3]; 3] };
        for dx in 0..3 {
            for dy in 0..3 {
                area.regions[dx][dy] = regions[dx][dy].as_ref();
            }
        }
        d.check(area.regions[1][1].unwrap()).unwrap();
        let img = draw_chunk(&d, &area, ChunkKey { floor: 0, rx: 50, ry: 50, bucket: 4, cx: 0, cy: 0 }, true);
        assert_eq!((img.width, img.height), (256, 256));
        let drawn = img.rgba.chunks(4).filter(|p| p[3] == 255).count();
        let (walls, doors) = (count(&img, WALL), count(&img, DOOR));
        eprintln!("cache {}: region 50_50 floor 0 at 4 px, {drawn} of 65536 pixels drawn, {walls} wall and {doors} door pixels", cache.id);
        assert!(drawn > 60_000, "the ground covers the region");
        assert!(walls > 1000 && doors > 10, "the castle's walls and doors are drawn");
        save("OSRS_MAP_PNG", &img);

        // At 40 px a chunk is 12 tiles: chunks (0..2, 1..3) hold tiles x 0..24, y 12..36.
        let (b, n) = (40u32, u32::from(chunk_tiles(40)));
        assert_eq!(n, 12);
        let (w, h) = (14 * b, 14 * b);
        let mut crop = Image { width: w, height: h, rgba: vec![0; (w * h * 4) as usize] };
        for cx in 0..2u8 {
            for cy in 1..3u8 {
                let c = draw_chunk(&d, &area, ChunkKey { floor: 0, rx: 50, ry: 50, bucket: 40, cx, cy }, true);
                // The chunk's top-left tile is (cx·n, cy·n + n − 1); the crop's (0, 31).
                let (left, top) = (u32::from(cx) * n * b, (31 - i64::from(u32::from(cy) * n + n - 1)) * i64::from(b));
                for y in 0..c.height {
                    let cy_px = top + i64::from(y);
                    if !(0..i64::from(h)).contains(&cy_px) {
                        continue;
                    }
                    for x in 0..c.width.min(w.saturating_sub(left)) {
                        let (from, to) = (((y * c.width + x) * 4) as usize, ((cy_px as u32 * w + left + x) * 4) as usize);
                        crop.rgba[to..to + 4].copy_from_slice(&c.rgba[from..from + 4]);
                    }
                }
            }
        }
        eprintln!("the castle's south-west corner at 40 px: {} wall and {} door pixels", count(&crop, WALL), count(&crop, DOOR));
        assert!(count(&crop, WALL) > 10_000);
        save("OSRS_MAP_WALLS_PNG", &crop);
    }

    /// Writes `img` as a PNG to the path in environment variable `var`, if it is set.
    fn save(var: &str, img: &Image) {
        let Ok(path) = std::env::var(var) else { return };
        let file = std::io::BufWriter::new(std::fs::File::create(&path).unwrap());
        let mut enc = png::Encoder::new(file, img.width, img.height);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header().unwrap().write_image_data(&img.rgba).unwrap();
        eprintln!("written to {path}");
    }
}
