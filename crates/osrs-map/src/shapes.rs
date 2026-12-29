//! The overlay shapes of a tile as exact polygons (RuneLite `MapImageDumper.java`,
//! BSD-2-Clause: `generateTileShapes`, `convertTileShape`, `convertTileRotation`).
//!
//! RuneLite rasterises eight masks at its fixed scale; their edges all run between tile
//! corners and edge midpoints, so each is a convex polygon here and drawn at any scale
//! (the masks' extra boundary pixels at 4 px are raster artefacts, left out).
//! Vertices are in tile units, x east, y north, from the tile's south-west corner.

type Poly<const N: usize> = [(f32, f32); N];

/// One clockwise quarter turn about the tile's centre (north-up): `(x, y) → (y, 1 − x)`.
const fn turn<const N: usize>(mut p: Poly<N>) -> Poly<N> {
    let mut i = 0;
    while i < N {
        p[i] = (p[i].1, 1.0 - p[i].0);
        i += 1;
    }
    p
}

/// A mask at rotations 0 to 3.
const fn rotations<const N: usize>(p: Poly<N>) -> [Poly<N>; 4] {
    let r1 = turn(p);
    let r2 = turn(r1);
    [p, r1, r2, turn(r2)]
}

const SW: (f32, f32) = (0.0, 0.0);
const SE: (f32, f32) = (1.0, 0.0);
const NE: (f32, f32) = (1.0, 1.0);
const NW: (f32, f32) = (0.0, 1.0);
const S: (f32, f32) = (0.5, 0.0);
const N: (f32, f32) = (0.5, 1.0);
const W: (f32, f32) = (0.0, 0.5);

/// The masks at rotation 0, as RuneLite's `TILE_SHAPE_2D[mask][0]`.
static MASK0: [Poly<3>; 4] = rotations([SW, SE, NW]); // half, on the diagonal
static MASK1: [Poly<3>; 4] = rotations([NW, N, SW]); // a wedge
static MASK2: [Poly<3>; 4] = rotations([N, NE, SE]); // a wedge
static MASK3: [Poly<4>; 4] = rotations([N, NE, SE, SW]); // mask 1's complement
static MASK4: [Poly<4>; 4] = rotations([NW, N, SE, SW]); // mask 2's complement
static MASK5: [Poly<4>; 4] = rotations([SW, S, N, NW]); // the west half
static MASK6: [Poly<3>; 4] = rotations([W, SW, S]); // a small corner
static MASK7: [Poly<5>; 4] = rotations([NW, NE, SE, S, W]); // all but a small corner

/// The overlay's part of a tile with path shape `shape` (0 to 11) and `rotation` (its
/// low two bits are used): `None` for the full tile (shape 0, or an unknown shape).
pub fn overlay_polygon(shape: u8, rotation: u8) -> Option<&'static [(f32, f32)]> {
    let r = usize::from(rotation & 3);
    // `convertTileShape` and `convertTileRotation`: shapes 9 to 11 reuse masks 0 and 7.
    let (mask, r) = match shape {
        1..=8 => (shape - 1, r),
        9 => (0, (r + 1) & 3),
        10 => (0, (r + 3) & 3),
        11 => (7, (r + 3) & 3),
        _ => return None,
    };
    Some(match mask {
        0 => &MASK0[r],
        1 => &MASK1[r],
        2 => &MASK2[r],
        3 => &MASK3[r],
        4 => &MASK4[r],
        5 => &MASK5[r],
        6 => &MASK6[r],
        _ => &MASK7[r],
    })
}

/// Twice a polygon's area (shoelace), for tests.
#[cfg(test)]
pub(crate) fn area(p: &[(f32, f32)]) -> f32 {
    let mut a = 0.0;
    for i in 0..p.len() {
        let (x0, y0) = p[i];
        let (x1, y1) = p[(i + 1) % p.len()];
        a += x0 * y1 - x1 * y0;
    }
    a.abs() / 2.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shapes_have_their_areas_and_full_tiles_none() {
        assert_eq!(overlay_polygon(0, 0), None);
        assert_eq!(overlay_polygon(12, 1), None);
        let areas: Vec<f32> = (1..=11).map(|s| area(overlay_polygon(s, 0).unwrap())).collect();
        assert_eq!(areas, [0.5, 0.25, 0.25, 0.75, 0.75, 0.5, 0.125, 0.875, 0.5, 0.5, 0.875]);
        assert_eq!(overlay_polygon(1, 1), Some(&[NW, SW, NE][..]));
        assert_eq!(overlay_polygon(9, 0), overlay_polygon(1, 1));
        assert_eq!(overlay_polygon(10, 0), overlay_polygon(1, 3));
        assert_eq!(overlay_polygon(11, 1), overlay_polygon(8, 0));
        assert_eq!(overlay_polygon(2, 6), overlay_polygon(2, 2));
    }
}
