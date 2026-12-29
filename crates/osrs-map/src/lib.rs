//! The Highlights map, drawn by the app from the game cache on OpenRS2 rather than
//! fetched as pictures. This crate holds no egui: it reads the data and draws pixels.
//!
//! So far: index 5's region groups (one per 64×64-tile region, id `rx << 8 | ry`):
//! file 0 is the terrain of all four planes, file 1 the locs; files 2 to 4 are not
//! used. Every stream is consumed exactly or refused ([`MapError::Refused`]): a
//! refused region is never drawn from that data. The shared definitions (underlays,
//! overlays, textures, locs, map scene sprites) and the ground colours: [`defs`],
//! [`colour`]. The ground of a region, its walls, doors and map scenes, drawn in chunks
//! at a chosen scale: [`draw`], with the overlay shapes as polygons ([`shapes`]). The data
//! kept on disk by checksum, and the game cache versions drawn from: [`store`].
//!
//! The formats follow RuneLite (BSD-2-Clause); each file cites its source. RuneLite's
//! notice is in osrs-js5/src/lib.rs and THIRD-PARTY-NOTICES.txt.
//! No Jagex data is bundled or committed: tests synthesise bytes.

pub mod colour;
pub mod defs;
pub mod draw;
pub mod region;
pub mod shapes;
pub mod store;

use std::fmt;

use osrs_js5::Js5Error;

pub use colour::{blend, hsl_to_rgb_full, overlay_rgb, underlay_hsl, UnderlayHsl};
pub use defs::{decode_defs, DefGroups, Defs, LocInfo, Sprite};
pub use draw::{bucket_for, chunk_reach, chunk_tiles, draw_chunk, Area, ChunkKey, Image, BUCKETS, CHUNK_PX};
pub use region::{decode_locs, decode_region, decode_terrain, region_id, Loc, Region, Tile, PLANES, SIDE};
pub use shapes::overlay_polygon;
pub use store::{DropError, Fetch, Found, OpenRs2Fetch, Store, Version, Versions, Whole, CACHE_CAP};

/// Why map data could not be had.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MapError {
    /// A download failed, or its bytes don't match their checksum: worth asking again later.
    Offline(String),
    /// The data is not in the shape this crate reads: asking again gives the same bytes.
    Refused(String),
}

impl From<Js5Error> for MapError {
    fn from(e: Js5Error) -> MapError {
        match e {
            Js5Error::Http(_) | Js5Error::Crc { .. } => MapError::Offline(e.to_string()),
            Js5Error::Format(_) => MapError::Refused(e.to_string()),
        }
    }
}

impl fmt::Display for MapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MapError::Offline(m) => write!(f, "{m}"),
            MapError::Refused(m) => write!(f, "map data refused: {m}"),
        }
    }
}

impl std::error::Error for MapError {}

/// A [`MapError::Refused`].
pub(crate) fn refused(m: impl Into<String>) -> MapError {
    MapError::Refused(m.into())
}

#[cfg(any(test, feature = "testutil"))]
pub mod testutil;

#[cfg(test)]
mod no_panic_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn js5_errors_sort_into_offline_and_refused() {
        assert!(matches!(MapError::from(Js5Error::Http("timed out".into())), MapError::Offline(_)));
        assert!(matches!(MapError::from(Js5Error::Crc { group: 12850 }), MapError::Offline(_)));
        let e = MapError::from(Js5Error::Format("terrain is truncated".into()));
        assert_eq!(e, MapError::Refused("terrain is truncated".into()));
        assert_eq!(e.to_string(), "map data refused: terrain is truncated");
        assert_eq!(MapError::from(Js5Error::Http("timed out".into())).to_string(), "download failed: timed out");
    }
}
