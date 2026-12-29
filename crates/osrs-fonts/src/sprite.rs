//! A font's two groups: the glyph frames (an index-8 sprite group, read by
//! `osrs_js5::decode_sprite_group`) and the metrics (index 13, RuneLite
//! `definitions/loaders/FontLoader.java`, BSD-2-Clause: 256 advances, then the ascent).
//! RuneLite's notice is in osrs-js5/src/lib.rs and THIRD-PARTY-NOTICES.txt.

use osrs_js5::{decode_sprite_group, SpriteFrame};

use crate::{format_err, FontError};

/// One glyph frame. Offsets are from the pen: `x` right, `y` down from the ascent line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Glyph {
    pub offset_x: i32,
    pub offset_y: i32,
    pub width: u32,
    pub height: u32,
    /// Row-major, `width * height`.
    pub lit: Vec<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Metrics {
    pub advances: [u8; 256],
    pub ascent: u8,
}

/// The frames of a sprite group as glyphs: a pixel is lit where its palette index or its
/// alpha is not 0 (the colours don't matter).
pub fn decode_sprites(b: &[u8]) -> Result<Vec<Glyph>, FontError> {
    let glyph = |f: SpriteFrame| Glyph {
        offset_x: f.offset_x.into(),
        offset_y: f.offset_y.into(),
        width: f.width.into(),
        height: f.height.into(),
        lit: f.indices.iter().enumerate().map(|(j, &i)| i != 0 || f.alpha.as_ref().is_some_and(|a| a[j] != 0)).collect(),
    };
    Ok(decode_sprite_group(b)?.frames.into_iter().map(glyph).collect())
}

/// The 257-byte metrics file: 256 advances, then the ascent.
pub fn parse_metrics(b: &[u8]) -> Result<Metrics, FontError> {
    if b.len() != 257 {
        return Err(format_err(format!("font metrics are {} bytes, expected 257", b.len())));
    }
    Ok(Metrics { advances: b[..256].try_into().unwrap(), ascent: b[256] })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{sprites, Frame};

    #[test]
    fn decode_sprites_row_and_column_major() {
        let g = sprites(&[
            Frame { flags: 0, x: 1, y: 2, w: 2, h: 1, indices: vec![1, 0] },
            Frame { flags: 1, x: 0, y: 3, w: 1, h: 2, indices: vec![0, 1] },
            // Column-major 2x2: stored by column, read back by row.
            Frame { flags: 1, x: 0, y: 0, w: 2, h: 2, indices: vec![1, 0, 1, 1] },
            Frame { flags: 0, x: 0, y: 0, w: 0, h: 0, indices: vec![] },
        ]);
        let f = decode_sprites(&g).unwrap();
        assert_eq!(f.len(), 4);
        assert_eq!(f[0], Glyph { offset_x: 1, offset_y: 2, width: 2, height: 1, lit: vec![true, false] });
        assert_eq!(f[1], Glyph { offset_x: 0, offset_y: 3, width: 1, height: 2, lit: vec![false, true] });
        assert_eq!(f[2].lit, vec![true, true, false, true]);
        assert_eq!(f[3].lit, Vec::<bool>::new());
        assert!(decode_sprites(&g[1..]).is_err(), "truncated pixels");
        assert!(decode_sprites(&[0]).is_err(), "too short for a footer");
    }

    #[test]
    fn parse_metrics_requires_257_bytes() {
        let mut b = vec![4u8; 257];
        b[65] = 7;
        b[256] = 12;
        let m = parse_metrics(&b).unwrap();
        assert_eq!(m.advances[65], 7);
        assert_eq!(m.advances[0], 4);
        assert_eq!(m.ascent, 12);
        assert!(parse_metrics(&b[..256]).is_err());
        b.push(0);
        assert!(parse_metrics(&b).is_err());
    }
}
