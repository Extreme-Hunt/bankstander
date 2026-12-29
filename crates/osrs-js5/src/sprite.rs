//! Paletted sprite groups (index 8; RuneLite `definitions/loaders/SpriteLoader.java`,
//! BSD-2-Clause). The footer, read from the end, holds the frame count, the group size,
//! the palette and per-frame offsets and sizes; the pixels start at offset 0. Each frame
//! is a flags byte (bit 0 column-major, bit 1 alpha plane; any other bit is refused),
//! then its palette indices, then the optional alpha plane.

use crate::{format_err, Js5Error};

/// One frame of a sprite group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpriteFrame {
    /// Where the frame sits in the group.
    pub offset_x: u16,
    pub offset_y: u16,
    pub width: u16,
    pub height: u16,
    /// Palette indices, row-major, `width * height`.
    pub indices: Vec<u8>,
    /// Opacity, laid out as `indices`, when the frame stores it.
    pub alpha: Option<Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpriteGroup {
    pub width: u16,
    pub height: u16,
    /// 0xRRGGBB. Index 0 is transparent (0); a stored 0 colour reads as 1.
    pub palette: Vec<u32>,
    pub frames: Vec<SpriteFrame>,
    /// Pixel bytes no frame took before the palette.
    pub unread: usize,
}

/// Decodes a decompressed sprite group.
pub fn decode_sprite_group(b: &[u8]) -> Result<SpriteGroup, Js5Error> {
    let short = || format_err("sprite group is truncated");
    let u16_at = |at: usize| u16::from_be_bytes([b[at], b[at + 1]]);
    let count = usize::from(u16_at(b.len().checked_sub(2).ok_or_else(short)?));
    let footer = b.len().checked_sub(7 + 8 * count).ok_or_else(short)?;
    let (width, height) = (u16_at(footer), u16_at(footer + 2));
    // The palette length - 1: the colours stored (index 0 is not).
    let colours = usize::from(b[footer + 4]);
    let field = |n: usize, i: usize| u16_at(footer + 5 + (n * count + i) * 2);
    // The pixels must end before the palette does.
    let pixels_end = footer.checked_sub(colours * 3).ok_or_else(short)?;
    let mut palette = vec![0];
    palette.extend(b[pixels_end..footer].as_chunks::<3>().0.iter().map(|c| u32::from_be_bytes([0, c[0], c[1], c[2]]).max(1)));

    let mut frames = Vec::with_capacity(count);
    let mut rest = &b[..pixels_end];
    let mut take = |n: usize| -> Result<&[u8], Js5Error> {
        let (head, tail) = rest.split_at_checked(n).ok_or_else(short)?;
        rest = tail;
        Ok(head)
    };
    for i in 0..count {
        let (w, h) = (usize::from(field(2, i)), usize::from(field(3, i)));
        let flags = take(1)?[0];
        if flags & !3 != 0 {
            return Err(format_err(format!("sprite frame {i} has unknown flags {flags:#x}")));
        }
        let mut plane = || -> Result<Vec<u8>, Js5Error> {
            let raw = take(w * h)?;
            if flags & 1 == 0 {
                return Ok(raw.to_vec());
            }
            // Column-major: stored x outer, y inner.
            let mut rows = vec![0; raw.len()];
            for (j, &v) in raw.iter().enumerate() {
                rows[j / h + j % h * w] = v;
            }
            Ok(rows)
        };
        let indices = plane()?;
        let alpha = if flags & 2 != 0 { Some(plane()?) } else { None };
        frames.push(SpriteFrame { offset_x: field(0, i), offset_y: field(1, i), width: field(2, i), height: field(3, i), indices, alpha });
    }
    Ok(SpriteGroup { width, height, palette, frames, unread: rest.len() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::sprite_group;

    #[test]
    fn sprite_group_round_trips_palette_and_frames() {
        let f = SpriteFrame { offset_x: 1, offset_y: 2, width: 2, height: 1, indices: vec![1, 0], alpha: None };
        let g = decode_sprite_group(&sprite_group(8, 8, &[0x00ff00], std::slice::from_ref(&f))).unwrap();
        assert_eq!((g.width, g.height, g.palette.clone(), g.unread), (8, 8, vec![0, 0x00ff00], 0));
        assert_eq!(g.frames, vec![f]);
    }

    #[test]
    fn sprite_group_column_major_and_alpha_planes() {
        // One 3x2 frame, column-major with alpha: both planes are stored column by column.
        let mut b = vec![3];
        b.extend([1, 4, 2, 5, 3, 6]);
        b.extend([10, 40, 20, 50, 30, 60]);
        b.extend([0, 0, 0]); // a stored 0 colour
        b.extend([0, 3, 0, 2, 1]); // group 3x2, palette length - 1
        b.extend([0, 0, 0, 0, 0, 3, 0, 2, 0, 1]); // offsets, size, count
        let g = decode_sprite_group(&b).unwrap();
        assert_eq!(g.palette, vec![0, 1], "a stored 0 colour reads as 1");
        assert_eq!(g.frames[0].indices, vec![1, 2, 3, 4, 5, 6]);
        assert_eq!(g.frames[0].alpha, Some(vec![10, 20, 30, 40, 50, 60]));
        assert_eq!(g.unread, 0);

        // The encoder writes row-major, with the alpha plane when there is one.
        let f = SpriteFrame { offset_x: 0, offset_y: 0, width: 2, height: 2, indices: vec![1, 0, 0, 1], alpha: Some(vec![9, 8, 7, 6]) };
        let g = decode_sprite_group(&sprite_group(2, 2, &[5, 6], &[f.clone(), f.clone()])).unwrap();
        assert_eq!((g.palette, g.frames), (vec![0, 5, 6], vec![f.clone(), f]));
    }

    #[test]
    fn sprite_group_counts_unread_pixel_bytes() {
        let f = SpriteFrame { offset_x: 0, offset_y: 0, width: 1, height: 1, indices: vec![1], alpha: None };
        let mut b = sprite_group(1, 1, &[5], &[f]);
        b.insert(2, 0); // after the flags and the one pixel, before the palette
        assert_eq!(decode_sprite_group(&b).unwrap().unread, 1);
    }

    /// Flag bits other than column-major (1) and alpha (2) are refused, not ignored.
    #[test]
    fn sprite_group_with_unknown_flag_bits_is_refused() {
        let f = SpriteFrame { offset_x: 0, offset_y: 0, width: 1, height: 1, indices: vec![1], alpha: None };
        let b = sprite_group(1, 1, &[5], &[f]);
        for flags in [4u8, 0x80] {
            let mut odd = b.clone();
            odd[0] = flags;
            let e = decode_sprite_group(&odd).unwrap_err();
            assert!(e.to_string().contains("flags"), "{e}");
        }
    }

    #[test]
    fn sprite_group_that_is_truncated_is_refused() {
        let f = SpriteFrame { offset_x: 0, offset_y: 0, width: 2, height: 1, indices: vec![1, 1], alpha: None };
        let b = sprite_group(2, 1, &[5], &[f]);
        assert!(decode_sprite_group(&b[1..]).is_err(), "truncated pixels");
        assert!(decode_sprite_group(&[0]).is_err(), "too short for a footer");
        assert!(decode_sprite_group(&[0, 9]).is_err(), "no room for nine frames");
    }
}
