//! Ground colours, as RuneLite draws its map: `definitions/UnderlayDefinition.java` and
//! `OverlayDefinition.java` (`calculateHsl`), `models/JagexColor.java` (`packHSLFull`,
//! `HSLtoRGBFull`) and `MapImageDumper.java` (the overlay rule and
//! `adjustHSLListness0`), BSD-2-Clause, runelite/runelite master `d986eca`
//! (2026-12-28). RuneLite's random jitter is left out, as RuneLite leaves it.
//!
//! "Full" HSL is three bytes, hue, saturation and lightness, each 0 to 255. Integer
//! steps truncate toward zero as Java's do (a red-magenta underlay has a negative hue).

/// An underlay's colour as the blend sums it (`UnderlayDefinition.calculateHsl`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnderlayHsl {
    /// `mult × h`: may be negative.
    pub hue: i32,
    pub sat: i32,
    pub light: i32,
    /// At least 1.
    pub mult: i32,
}

/// The shared part of both `calculateHsl`s: (h in turns, which may be negative,
/// saturation and lightness as fractions).
fn hsl(rgb: u32) -> (f64, f64, f64) {
    let r = f64::from(rgb >> 16 & 255) / 256.0;
    let g = f64::from(rgb >> 8 & 255) / 256.0;
    let b = f64::from(rgb & 255) / 256.0;
    let min = r.min(g).min(b);
    let max = r.max(g).max(b);
    let l = (min + max) / 2.0;
    let (mut h, mut s) = (0.0, 0.0);
    if min != max {
        if l < 0.5 {
            s = (max - min) / (max + min);
        }
        if l >= 0.5 {
            s = (max - min) / (2.0 - max - min);
        }
        if r == max {
            h = (g - b) / (max - min);
        } else if g == max {
            h = 2.0 + (b - r) / (max - min);
        } else {
            h = 4.0 + (r - g) / (max - min);
        }
    }
    (h / 6.0, s, l)
}

/// A fraction as a byte, as RuneLite's `(int) (v * 256)` then clamped.
fn byte(v: f64) -> i32 {
    ((v * 256.0) as i32).clamp(0, 255)
}

pub fn underlay_hsl(rgb: u32) -> UnderlayHsl {
    let (h, s, l) = hsl(rgb);
    let mult = if l > 0.5 { (s * (1.0 - l) * 512.0) as i32 } else { (s * l * 512.0) as i32 }.max(1);
    UnderlayHsl { hue: (f64::from(mult) * h) as i32, sat: byte(s), light: byte(l), mult }
}

/// The colour of a set of underlay samples (the blend window around a tile): the means
/// of `hue × 256 / mult`, saturation and lightness, as full HSL. `None` with no sample.
pub fn blend(samples: &[UnderlayHsl]) -> Option<u32> {
    if samples.is_empty() {
        return None;
    }
    let (mut hue, mut sat, mut light) = (0i64, 0i64, 0i64);
    for &u in samples {
        let (h, s, l) = blend_terms(u);
        hue += h;
        sat += s;
        light += l;
    }
    Some(blend_mean(hue, sat, light, samples.len() as i64))
}

/// One underlay's terms in a blend's sums: `hue × 256 / mult` (truncating), saturation,
/// lightness.
pub(crate) fn blend_terms(u: UnderlayHsl) -> (i64, i64, i64) {
    (i64::from(u.hue * 256 / u.mult), i64::from(u.sat), i64::from(u.light))
}

/// The colour of `n` (at least 1) samples whose [`blend_terms`] sum to `hue`, `sat` and
/// `light`.
pub(crate) fn blend_mean(hue: i64, sat: i64, light: i64, n: i64) -> u32 {
    hsl_to_rgb_full((hue / n) as i32, (sat / n) as i32, ((light / n) as i32).clamp(0, 255))
}

/// `OverlayDefinition.calculateHsl`: full HSL with hue `256 × h`.
fn overlay_hsl(rgb: u32) -> (i32, i32, i32) {
    let (h, s, l) = hsl(rgb);
    ((256.0 * h) as i32, byte(s), byte(l))
}

/// An overlay's colour, `None` when it is not drawn. `texture_colour` is its texture's
/// missing colour (a u16 HSL: hue bits 10 to 15, saturation 7 to 9, lightness 0 to 6),
/// when it has a texture; `secondary` its op-7 colour. A texture's colour, else the
/// overlay's own (none for `0xFF00FF`), has its lightness × 0.898; a secondary colour
/// replaces either, unadjusted.
pub fn overlay_rgb(rgb: u32, texture_colour: Option<u16>, secondary: Option<u32>) -> Option<u32> {
    if let Some(rgb2) = secondary {
        let (h, s, l) = overlay_hsl(rgb2);
        return Some(hsl_to_rgb_full(h, s, l));
    }
    let (h, s, l) = match texture_colour {
        Some(c) => {
            let c = i32::from(c);
            ((c >> 10 & 63) * 4, (c >> 7 & 7) * 32, (c & 127) * 2)
        }
        None if rgb == 0xFF00FF => return None,
        None => overlay_hsl(rgb),
    };
    // `adjustHSLListness0`, on the packed (so byte-masked) lightness.
    let light = (((l & 255) as f64 * 0.898) as i32).clamp(2, 255);
    Some(hsl_to_rgb_full(h, s, light))
}

/// `JagexColor.HSLtoRGBFull` of `packHSLFull(h, s, l)` (each masked to a byte): plain
/// HSL to RGB on `/256` channels; black comes out as 1.
pub fn hsl_to_rgb_full(h: i32, s: i32, l: i32) -> u32 {
    let hue = f64::from(h & 255) / 256.0;
    let sat = f64::from(s & 255) / 256.0;
    let lum = f64::from(l & 255) / 256.0;
    let chroma = (1.0 - (2.0 * lum - 1.0).abs()) * sat;
    let x = chroma * (1.0 - ((hue * 6.0) % 2.0 - 1.0).abs());
    let m = lum - chroma / 2.0;
    let (mut r, mut g, mut b) = (m, m, m);
    match (hue * 6.0) as i32 {
        0 => (r, g) = (r + chroma, g + x),
        1 => (g, r) = (g + chroma, r + x),
        2 => (g, b) = (g + chroma, b + x),
        3 => (b, g) = (b + chroma, g + x),
        4 => (b, r) = (b + chroma, r + x),
        _ => (r, b) = (r + chroma, b + x),
    }
    let channel = |v: f64| ((v * 256.0) as i32 & 255) as u32;
    match channel(r) << 16 | channel(g) << 8 | channel(b) {
        0 => 1,
        rgb => rgb,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Expected values from the research's Python port (`blend.py`, `render.py`).
    #[test]
    fn underlay_blend_matches_the_port() {
        let (g, b) = (underlay_hsl(0x50A030), underlay_hsl(0x806040));
        assert_eq!(g, UnderlayHsl { hue: 32, sat: 137, light: 104, mult: 112 });
        assert_eq!(blend(&[g]), Some(0x509F30));
        assert_eq!(blend(&[b]), Some(0x7F5E40));
        assert_eq!(blend(&[g, b]), Some(0x888F38));
        assert_eq!(blend(&[underlay_hsl(0)]), Some(0x000001));
        assert_eq!(blend(&[]), None);
    }

    #[test]
    fn overlay_colours_match_the_port() {
        assert_eq!(overlay_rgb(0x2050C0, None, None), Some(0x1C4AAB));
        assert_eq!(overlay_rgb(0x806040, None, None), Some(0x725539));
        assert_eq!(overlay_rgb(0x123456, Some(0x1234), None), Some(0x8B512E));
        assert_eq!(overlay_rgb(0xFF00FF, None, None), None);
        assert_eq!(overlay_rgb(0xFF00FF, None, Some(0x2050C0)), Some(0x2053BF));
    }

    /// Java's integer division truncates toward zero. Worked by hand from the Java
    /// formulas for 0xC02050: r, g, b = 0.75, 0.125, 0.3125; l = 0.4375, s = 5/7, so
    /// sat 182, light 112, mult 160; h = −0.3/6 and hue = (int) (160 × h) = −7 (the
    /// double is just above −8). −7 × 256 / 160 = −11.2 → −11 (Python's floor: −12).
    /// HSL (−11 & 255 = 245, 182, 112) is 0xBF2049; the floor's 244 would be 0xBF204D.
    #[test]
    fn negative_hues_truncate_as_java() {
        assert_eq!(underlay_hsl(0xC02050), UnderlayHsl { hue: -7, sat: 182, light: 112, mult: 160 });
        assert_eq!(blend(&[underlay_hsl(0xC02050)]), Some(0xBF2049));
    }
}
