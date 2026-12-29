//! The map's ground drawn for one chunk of a region, at a chosen number of pixels per
//! tile, as RuneLite's `MapImageDumper.java` draws it (BSD-2-Clause: `drawMap`,
//! `drawTile` and the per-plane `drawMap`): underlays blended over their neighbours,
//! overlays over their shapes ([`overlay_polygon`]), bridges and the settings bits, then
//! the floors below the one shown darkened beneath it.
//!
//! A region is drawn in square chunks of at most [`CHUNK_PX`] pixels: at bucket `b` px
//! per tile a chunk is [`chunk_tiles`]`(b)` tiles square. Nothing drawn is transparent.

use crate::colour::{blend_mean, blend_terms};
use crate::{overlay_polygon, Defs, Region, Tile, PLANES, SIDE};

/// The scales chunks are drawn at, in pixels per tile.
pub const BUCKETS: [u16; 6] = [4, 8, 16, 32, 64, 128];
/// The most pixels along a chunk's side.
pub const CHUNK_PX: u32 = 512;

/// The bucket to draw at for `px_per_tile` on screen: the smallest at least as large,
/// else the largest.
pub fn bucket_for(px_per_tile: f32) -> u16 {
    BUCKETS.into_iter().find(|&b| px_per_tile <= f32::from(b)).unwrap_or(BUCKETS[5])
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

/// Draws the ground of chunk `key` of `area`'s centre (which passed [`Defs::check`]).
/// The floor is at most 3 and the bucket 1 to [`CHUNK_PX`] (so a side is at most
/// `CHUNK_PX`); tiles past the region's edge, and an area without a centre, draw nothing.
pub fn draw_chunk(defs: &Defs, area: &Area, key: ChunkKey) -> Image {
    let b = key.bucket.clamp(1, CHUNK_PX as u16);
    let n = usize::from(chunk_tiles(b));
    let side = n * usize::from(b);
    let mut out = vec![0u32; side * side];
    if let Some(centre) = area.regions[1][1] {
        let floor = usize::from(key.floor).min(PLANES - 1);
        let mut ground = Ground { defs, area, centre, x0: usize::from(key.cx) * n, y0: usize::from(key.cy) * n, n, b: usize::from(b), blends: Default::default() };
        // Per pixel the topmost layer drawn there, from the floor down; layers below the
        // floor with each channel halved once.
        for z in 0..=floor {
            let layer = ground.layer(z);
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
        // In units of half a pixel, from the tile's south-west corner: exact.
        let poly: Option<Vec<(i64, i64)>> = poly.map(|v| v.iter().map(|&(x, y)| ((x * 2.0 * b as f32) as i64, (y * 2.0 * b as f32) as i64)).collect());
        for j in 0..b {
            for i in 0..b {
                let centre = (2 * i as i64 + 1, 2 * (b - j) as i64 - 1);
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

/// Whether convex polygon `poly` holds `pt`, a point on an edge counting as inside.
fn contains(poly: &[(i64, i64)], pt: (i64, i64)) -> bool {
    let (mut pos, mut neg) = (false, false);
    for (k, &(x0, y0)) in poly.iter().enumerate() {
        let (x1, y1) = poly[(k + 1) % poly.len()];
        let cross = (x1 - x0) * (pt.1 - y0) - (y1 - y0) * (pt.0 - x0);
        pos |= cross > 0;
        neg |= cross < 0;
    }
    !(pos && neg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shapes::area;
    use crate::testutil::{def_groups, locs, region_group, terrain};
    use crate::{decode_defs, decode_region, Tile, SIDE};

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
        assert_eq!(BUCKETS.map(chunk_tiles), [64, 64, 32, 16, 8, 4]);
    }

    #[test]
    fn a_lone_underlay_tile_is_its_colour() {
        let r = region(50, 50, &[(0, 10, 20, under(0))]);
        let img = draw_chunk(&defs(), &Area::alone(&r), key(0, 8, 0, 0));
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
        let alone = draw_chunk(&d, &Area::alone(&centre), key(0, 8, 0, 0));
        let at = |img: &Image, x| tile_px(img, 8, x, 30, 3, 3);
        assert_eq!((at(&alone, 63), at(&alone, 0)), (opaque(GREEN), opaque(GREEN)));

        let mut east = Area::alone(&centre);
        east.regions[2][1] = Some(&other);
        let east = draw_chunk(&d, &east, key(0, 8, 0, 0));
        assert_ne!(at(&east, 63), opaque(GREEN));
        assert_ne!(at(&east, 59), opaque(GREEN));
        assert_eq!(at(&east, 58), opaque(GREEN));

        let mut west = Area::alone(&centre);
        west.regions[0][1] = Some(&other);
        let west = draw_chunk(&d, &west, key(0, 8, 0, 0));
        assert_ne!(at(&west, 3), opaque(GREEN));
        assert_eq!(at(&west, 4), opaque(GREEN));

        // North and south as east and west, by a column of tiles.
        let at = |img: &Image, y| tile_px(img, 8, 30, y, 3, 3);
        let mut north = Area::alone(&centre);
        north.regions[1][2] = Some(&other);
        let north = draw_chunk(&d, &north, key(0, 8, 0, 0));
        assert_ne!(at(&north, 59), opaque(GREEN));
        assert_eq!(at(&north, 58), opaque(GREEN));
        let mut south = Area::alone(&centre);
        south.regions[1][0] = Some(&other);
        let south = draw_chunk(&d, &south, key(0, 8, 0, 0));
        assert_ne!(at(&south, 3), opaque(GREEN));
        assert_eq!(at(&south, 4), opaque(GREEN));

        // A diagonal neighbour counts too: the corner tile reaches it.
        let mut corner = Area::alone(&centre);
        corner.regions[2][2] = Some(&other);
        let corner = draw_chunk(&d, &corner, key(0, 8, 0, 0));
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
        let img = draw_chunk(&defs(), &Area::alone(&r), key(0, 8, 0, 0));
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
                let img = draw_chunk(&d, &Area::alone(&r), key(0, 16, 0, 0));
                assert_eq!(img.width, 32 * 16);
                let lit = img.rgba.chunks(4).filter(|p| p == &[0x1C, 0x4A, 0xAB, 255]).count();
                let others = img.rgba.chunks(4).filter(|p| p[3] != 0).count() - lit;
                let want = area(overlay_polygon(shape, rotation).unwrap()) * 256.0;
                assert!(want <= lit as f32 && lit as f32 <= want + 16.0, "shape {shape} rotation {rotation}: {lit} pixels for {want}");
                assert_eq!(others, 0);
            }
        }
        let r = region(50, 50, &[(0, 0, 31, over(0, 1, 0))]);
        let img = draw_chunk(&d, &Area::alone(&r), key(0, 16, 0, 0));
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
            let img = draw_chunk(&d, &Area::alone(&r), key(0, 16, 0, 0));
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
        let img = draw_chunk(&d, &Area::alone(&r), key(0, 8, 0, 0));
        let at = |x, y| tile_px(&img, 8, x, y, 4, 4);
        assert_eq!(at(1, 1), opaque(TEXTURED), "a bridge shows plane 1 on floor 0");
        assert_eq!(at(2, 2) >> 24, 0, "settings 16 hides the tile");
        assert_eq!(at(3, 3), opaque(BLUE), "settings 8 on plane 1 shows it on floor 0");
        assert_eq!(at(4, 4) >> 24, 255);

        // A bridge's plane-1 part with a partial overlay lies over plane 0.
        let half = Tile { settings: 2, ..over(0, 1, 0) };
        let r = region(50, 50, &[(0, 1, 1, under(1)), (1, 1, 1, half)]);
        let img = draw_chunk(&d, &Area::alone(&r), key(0, 8, 0, 0));
        assert_eq!(tile_px(&img, 8, 1, 1, 0, 7), opaque(BLUE));
        assert_eq!(tile_px(&img, 8, 1, 1, 7, 0), opaque(0x7F5E40), "plane 0's underlay 1 under the bridge");
    }

    #[test]
    fn upper_floor_over_halved_lower_floor() {
        let d = defs();
        let r = region(50, 50, &[(0, 0, 0, under(0)), (0, 1, 0, over(1, 0, 0)), (0, 2, 0, Tile { underlay: Some(1), ..over(0, 3, 1) }), (0, 3, 0, under(1)), (1, 5, 5, over(0, 0, 0))]);
        let a = Area::alone(&r);
        let (lower, upper) = (draw_chunk(&d, &a, key(0, 8, 0, 0)), draw_chunk(&d, &a, key(1, 8, 0, 0)));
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
        let img = draw_chunk(&d, &Area::alone(&r), key(0, 128, 0, 15));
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
        let zero = draw_chunk(&d, &a, key(0, 0, 0, 0));
        assert_eq!((zero.width, px(&zero, 0, 0)), (64, opaque(GREEN)));
        for bucket in [513, 4096, u16::MAX] {
            let big = draw_chunk(&d, &a, key(0, bucket, 0, 0));
            assert_eq!((big.width, big.height, big.rgba.len()), (512, 512, 512 * 512 * 4), "bucket {bucket}");
            assert_eq!(px(&big, 0, 0), opaque(GREEN));
        }
        let far = draw_chunk(&d, &a, key(9, 128, 255, 255));
        assert_eq!((far.width, far.rgba.iter().filter(|&&b| b != 0).count()), (512, 0));
        let odd = draw_chunk(&d, &a, key(0, 5, 0, 0));
        assert_eq!(px(&odd, 0, 0), opaque(GREEN));
        let none = Area { regions: [[None; 3]; 3] };
        assert!(draw_chunk(&d, &none, key(0, 4, 0, 0)).rgba.iter().all(|&b| b == 0));
    }

    /// Draws region 50_50's plane 0 from the newest cache on OpenRS2, with its eight
    /// neighbours, at 4 px per tile. The picture is written only to the path in
    /// `OSRS_MAP_PNG` (nothing is saved by default).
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
        let img = draw_chunk(&d, &area, ChunkKey { floor: 0, rx: 50, ry: 50, bucket: 4, cx: 0, cy: 0 });
        assert_eq!((img.width, img.height), (256, 256));
        let drawn = img.rgba.chunks(4).filter(|p| p[3] == 255).count();
        eprintln!("cache {}: region 50_50 plane 0 at 4 px, {drawn} of 65536 pixels drawn", cache.id);
        assert!(drawn > 60_000, "the ground covers the region");
        if let Ok(path) = std::env::var("OSRS_MAP_PNG") {
            let file = std::io::BufWriter::new(std::fs::File::create(&path).unwrap());
            let mut enc = png::Encoder::new(file, img.width, img.height);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            enc.write_header().unwrap().write_image_data(&img.rgba).unwrap();
            eprintln!("written to {path}");
        }
    }
}
