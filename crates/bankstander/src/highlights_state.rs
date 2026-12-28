//! The Highlights screen's model: tile markers grouped into places, and the grouping kept
//! for a visit. No UI; `ui::highlights` draws it.
//!
//! A marker's place is the nearest of the game's world-map labels when they are known
//! ([`LabelIndex`]), so markers near one name are one place; a marker with no label near
//! (or with no labels known) groups by map region, named after the region's centre in
//! world tiles ("Around 3232, 3232"), never by a region number. Named places are listed
//! first, by name, then those by position. A visit's grouping is kept: labels arriving
//! while the list is shown never regroup it.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use osrs_formats::TileMarker;
use osrs_menus::{MapLabel, LABEL_LARGE};

use crate::session::HighlightsRead;

/// How far a label names a marker: within 48 tiles (straight-line distance), about the
/// span of a town on the world map.
pub const LABEL_RADIUS: u32 = 48;

/// The side of a [`LabelIndex`] bucket in tiles: a map region.
const BUCKET: u32 = 64;

/// The game's world-map labels that can name a place: small and medium ones (large ones
/// name oceans and kingdoms), bucketed by map region for [`LabelIndex::nearest`].
#[derive(Debug, Default)]
pub struct LabelIndex {
    labels: Vec<MapLabel>,
    /// Indices into `labels` by region (x / 64, y / 64).
    buckets: HashMap<(u32, u32), Vec<usize>>,
}

impl LabelIndex {
    pub fn new(labels: &[MapLabel]) -> LabelIndex {
        let labels: Vec<MapLabel> = labels.iter().filter(|l| l.size < LABEL_LARGE && !l.name.trim().is_empty()).cloned().collect();
        let mut buckets: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
        for (i, l) in labels.iter().enumerate() {
            buckets.entry((l.x / BUCKET, l.y / BUCKET)).or_default().push(i);
        }
        LabelIndex { labels, buckets }
    }

    /// The name of the label nearest the tile at `x`, `y` within [`LABEL_RADIUS`]: one on
    /// `plane` if any is that near, else one on any floor. Equally near, the name first
    /// in order wins.
    pub fn nearest(&self, x: u32, y: u32, plane: u8) -> Option<&str> {
        let r = LABEL_RADIUS;
        let mut same: Option<(u64, &str)> = None;
        let mut any: Option<(u64, &str)> = None;
        for bx in x.saturating_sub(r) / BUCKET..=x.saturating_add(r) / BUCKET {
            for by in y.saturating_sub(r) / BUCKET..=y.saturating_add(r) / BUCKET {
                for &i in self.buckets.get(&(bx, by)).into_iter().flatten() {
                    let l = &self.labels[i];
                    let (dx, dy) = (u64::from(l.x.abs_diff(x)), u64::from(l.y.abs_diff(y)));
                    let d = dx * dx + dy * dy;
                    if d > u64::from(r * r) {
                        continue;
                    }
                    let this = Some((d, l.name.as_str()));
                    if l.plane == plane && (same.is_none() || this < same) {
                        same = this;
                    }
                    if any.is_none() || this < any {
                        any = this;
                    }
                }
            }
        }
        same.or(any).map(|(_, name)| name)
    }
}

/// Tile markers that are in one place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub name: String,
    /// Indices into the markers grouped, in their order.
    pub markers: Vec<usize>,
}

/// A map region's side in tiles.
const REGION: i32 = 64;

/// What a place is known by, in the order places are listed: those named by a label by
/// name, then those named by position by their region's centre, west to east, then south
/// to north (numbers in order, not as text).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum PlaceKey {
    Label(String),
    Around(i32, i32),
}

impl PlaceKey {
    fn name(&self) -> String {
        match self {
            PlaceKey::Label(n) => n.clone(),
            PlaceKey::Around(x, y) => format!("Around {x}, {y}"),
        }
    }
}

/// The place a marker without a near label is in: its region's centre.
fn around(m: &TileMarker) -> PlaceKey {
    let centre = |v: i32| v.div_euclid(REGION) * REGION + REGION / 2;
    PlaceKey::Around(centre(m.x), centre(m.y))
}

/// `markers` grouped into places: by the nearest label where `labels` has one (listed by
/// name), else by map region (named "Around x, y", listed by position).
pub fn group_markers(markers: &[TileMarker], labels: Option<&LabelIndex>) -> Vec<Place> {
    let mut by_key: BTreeMap<PlaceKey, Vec<usize>> = BTreeMap::new();
    for (i, m) in markers.iter().enumerate() {
        let near = labels.and_then(|l| l.nearest(m.x.max(0) as u32, m.y.max(0) as u32, m.plane));
        let key = near.map_or_else(|| around(m), |n| PlaceKey::Label(n.to_owned()));
        by_key.entry(key).or_default().push(i);
    }
    by_key.into_iter().map(|(key, markers)| Place { name: key.name(), markers }).collect()
}

/// The places of one Highlights read, kept while it is shown: grouped again only for
/// another read, or for labels that were there when the list was opened and weren't at
/// the last grouping (never for labels arriving while it shows).
#[derive(Default)]
pub struct PlaceCache {
    /// What the places were grouped from: the read and whether labels were used.
    of: Option<(Arc<HighlightsRead>, bool)>,
    /// Whether labels were there when the list was last opened.
    labels_on_entry: bool,
    places: Vec<Place>,
    /// How many groupings were made (tests).
    groupings: usize,
}

impl PlaceCache {
    /// The places of `read`'s markers. `entering`: the list was just opened, so labels
    /// there now are used from here on.
    pub fn places(&mut self, read: &Arc<HighlightsRead>, labels: Option<&LabelIndex>, entering: bool) -> &[Place] {
        if entering {
            self.labels_on_entry = labels.is_some();
        }
        let use_labels = self.labels_on_entry && labels.is_some();
        let same = self.of.as_ref().is_some_and(|(r, l)| Arc::ptr_eq(r, read) && *l == use_labels);
        if !same {
            self.places = match &**read {
                HighlightsRead::Read(h) => group_markers(&h.markers, labels.filter(|_| use_labels)),
                HighlightsRead::Unreadable(_) => Vec::new(),
            };
            self.of = Some((read.clone(), use_labels));
            self.groupings += 1;
        }
        &self.places
    }

    /// Whether the places are of another read than `read` (or none yet).
    pub fn stale_for(&self, read: &Arc<HighlightsRead>) -> bool {
        !self.of.as_ref().is_some_and(|(r, _)| Arc::ptr_eq(r, read))
    }

    #[cfg(test)]
    pub fn groupings(&self) -> usize {
        self.groupings
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use osrs_formats::Highlights;

    fn marker(plane: u8, x: i32, y: i32) -> TileMarker {
        let file = format!("{}_{}_thl.json", x / 64, y / 64);
        let line = format!("{plane},{},{}", x % 64, y % 64);
        TileMarker { key: format!("{file}|{line}"), line, plane, x, y }
    }

    fn read(markers: Vec<TileMarker>) -> Arc<HighlightsRead> {
        Arc::new(HighlightsRead::Read(Highlights { markers, ..Highlights::default() }))
    }

    #[test]
    fn no_labels_group_by_region_named_by_its_centre() {
        // Two regions: (50, 50) twice (one upstairs), and (45, 51).
        let ms = [marker(0, 3203, 3205), marker(0, 2934, 3282), marker(1, 3210, 3200), marker(0, 3255, 3263)];
        let places = group_markers(&ms, None);
        let named: Vec<(&str, &[usize])> = places.iter().map(|p| (p.name.as_str(), p.markers.as_slice())).collect();
        assert_eq!(named, [("Around 2912, 3296", &[1][..]), ("Around 3232, 3232", &[0, 2, 3][..])], "by position, markers in order");
        // By number, not as text: x 10 016 comes after 2 912; then y.
        let far = [marker(0, 10_000, 100), marker(0, 2934, 9000), marker(0, 2934, 3282)];
        let names: Vec<String> = group_markers(&far, None).into_iter().map(|p| p.name).collect();
        assert_eq!(names, ["Around 2912, 3296", "Around 2912, 8992", "Around 10016, 96"]);
        // A label index that knows nothing near names nothing either.
        assert_eq!(group_markers(&ms, Some(&LabelIndex::default())), places);
        assert!(group_markers(&[], None).is_empty());
    }

    fn label(name: &str, plane: u8, x: u32, y: u32, size: u8) -> MapLabel {
        MapLabel { name: name.into(), x, y, plane, size }
    }

    #[test]
    fn nearest_within_radius_else_none() {
        let ix = LabelIndex::new(&[label("Testville", 0, 3200, 3200, 0), label("Testmoor", 0, 3300, 3200, 1)]);
        assert_eq!(ix.nearest(3200, 3200, 0), Some("Testville"), "on it");
        assert_eq!(ix.nearest(3240, 3210, 0), Some("Testville"), "the nearer of two");
        assert_eq!(ix.nearest(3260, 3200, 0), Some("Testmoor"), "a medium label names too");
        // 48 tiles straight-line: 48 west names, 34 west and 34 south (48.08) doesn't.
        assert_eq!(ix.nearest(3152, 3200, 0), Some("Testville"));
        assert_eq!(ix.nearest(3151, 3200, 0), None);
        assert_eq!(ix.nearest(3166, 3166, 0), None);
        // Across a region's edge (3200 is region 50's first tile; 3190 is region 49's).
        let edge = LabelIndex::new(&[label("Testford", 0, 3191, 3263, 0)]);
        assert_eq!(edge.nearest(3230, 3270, 0), Some("Testford"));
        // Near the world's edge, nothing wraps.
        let corner = LabelIndex::new(&[label("Testcorner", 0, 0, 0, 0)]);
        assert_eq!(corner.nearest(10, 10, 0), Some("Testcorner"));
        assert_eq!(LabelIndex::new(&[]).nearest(3200, 3200, 0), None);
        assert_eq!(LabelIndex::new(&[label(" ", 0, 3200, 3200, 0)]).nearest(3200, 3200, 0), None, "a blank name names nothing");
    }

    #[test]
    fn nearest_prefers_same_floor() {
        let ix = LabelIndex::new(&[label("Testville", 0, 3200, 3200, 0), label("Testville Tower", 1, 3230, 3200, 0)]);
        assert_eq!(ix.nearest(3201, 3200, 1), Some("Testville Tower"), "upstairs, the farther label upstairs");
        assert_eq!(ix.nearest(3229, 3200, 0), Some("Testville"), "downstairs, the label downstairs");
        // No label on the marker's floor near: the nearest on any floor.
        assert_eq!(ix.nearest(3195, 3200, 2), Some("Testville"));
        assert_eq!(ix.nearest(3240, 3200, 3), Some("Testville Tower"));
    }

    #[test]
    fn large_labels_never_names() {
        let ix = LabelIndex::new(&[label("Kingdom of Testia", 0, 3200, 3200, LABEL_LARGE), label("Testville", 0, 3240, 3200, 0)]);
        assert_eq!(ix.nearest(3200, 3200, 0), Some("Testville"), "the large label on the tile is passed over");
        assert_eq!(ix.nearest(3160, 3200, 0), None, "and never names, even alone");
    }

    #[test]
    fn nearest_tie_breaks_by_name() {
        // Equally near (10 tiles), in either order given: the name first in order.
        for labels in [[label("Testwick", 0, 3210, 3200, 0), label("Testbury", 0, 3190, 3200, 0)], [label("Testbury", 0, 3200, 3190, 0), label("Testwick", 0, 3200, 3210, 0)]] {
            assert_eq!(LabelIndex::new(&labels).nearest(3200, 3200, 0), Some("Testbury"));
        }
    }

    #[test]
    fn labels_group_markers_by_place_named_first() {
        let ix = LabelIndex::new(&[label("Testville", 0, 3200, 3200, 0), label("Aston", 0, 2900, 3300, 0)]);
        // Two near Testville (in two regions), one near Aston, one near nothing.
        let ms = [marker(0, 3205, 3205), marker(0, 5000, 5000), marker(0, 2934, 3282), marker(1, 3195, 3190)];
        let named: Vec<(String, Vec<usize>)> = group_markers(&ms, Some(&ix)).into_iter().map(|p| (p.name, p.markers)).collect();
        let want = [("Aston", vec![2]), ("Testville", vec![0, 3]), ("Around 5024, 5024", vec![1])];
        assert_eq!(named, want.map(|(n, m)| (n.to_string(), m)), "by label name first, then by position");
    }

    #[test]
    fn grouping_kept_per_read_and_never_redone_while_shown() {
        let labels = LabelIndex::default();
        let mut cache = PlaceCache::default();
        let r = read(vec![marker(0, 3203, 3205)]);
        assert_eq!(cache.places(&r, None, true).len(), 1);
        for _ in 0..10 {
            cache.places(&r, None, false);
        }
        assert_eq!(cache.groupings(), 1, "the same read is grouped once");
        // Labels arriving while the list shows: kept as grouped.
        cache.places(&r, Some(&labels), false);
        assert_eq!(cache.groupings(), 1, "never regrouped mid-visit");
        // Another read (a disk check, another account) is grouped again, still as on entry.
        let r2 = read(vec![marker(0, 3203, 3205), marker(0, 2934, 3282)]);
        assert!(cache.stale_for(&r2) && !cache.stale_for(&r));
        assert_eq!(cache.places(&r2, Some(&labels), false).len(), 2);
        assert_eq!(cache.groupings(), 2);
        cache.places(&r2, Some(&labels), false);
        assert_eq!(cache.groupings(), 2);
        // The next visit uses the labels there on entry.
        cache.places(&r2, Some(&labels), true);
        assert_eq!(cache.groupings(), 3, "labels known on entry are used");
        // An unreadable folder has no places.
        let bad = Arc::new(HighlightsRead::Unreadable("could not read Highlights".into()));
        assert!(cache.places(&bad, None, true).is_empty());
    }
}
