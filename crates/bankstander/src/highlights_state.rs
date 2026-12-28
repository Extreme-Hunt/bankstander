//! The Highlights screen's model: tile markers grouped into places, and the grouping kept
//! for a visit. No UI; `ui::highlights` draws it.
//!
//! A place is named by the nearest of the game's world-map labels when they are known
//! ([`LabelIndex`]); without them markers group by map region, each group named after the
//! region's centre in world tiles ("Around 3232, 3232"), never by a region number. A
//! visit's grouping is kept: labels arriving while the list is shown never regroup it.

use std::collections::BTreeMap;
use std::sync::Arc;

use osrs_formats::TileMarker;

use crate::session::HighlightsRead;

/// The game's world-map labels, for naming places. Not read yet: nothing is ever near.
#[derive(Debug, Default)]
pub struct LabelIndex;

impl LabelIndex {
    /// The name of the label nearest the tile at `x`, `y` on `plane`, if one is near.
    pub fn nearest(&self, _x: u32, _y: u32, _plane: u8) -> Option<&str> {
        None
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
        assert_eq!(group_markers(&ms, Some(&LabelIndex)), places);
        assert!(group_markers(&[], None).is_empty());
    }

    #[test]
    fn grouping_kept_per_read_and_never_redone_while_shown() {
        let mut cache = PlaceCache::default();
        let r = read(vec![marker(0, 3203, 3205)]);
        assert_eq!(cache.places(&r, None, true).len(), 1);
        for _ in 0..10 {
            cache.places(&r, None, false);
        }
        assert_eq!(cache.groupings(), 1, "the same read is grouped once");
        // Labels arriving while the list shows: kept as grouped.
        cache.places(&r, Some(&LabelIndex), false);
        assert_eq!(cache.groupings(), 1, "never regrouped mid-visit");
        // Another read (a disk check, another account) is grouped again, still as on entry.
        let r2 = read(vec![marker(0, 3203, 3205), marker(0, 2934, 3282)]);
        assert!(cache.stale_for(&r2) && !cache.stale_for(&r));
        assert_eq!(cache.places(&r2, Some(&LabelIndex), false).len(), 2);
        assert_eq!(cache.groupings(), 2);
        cache.places(&r2, Some(&LabelIndex), false);
        assert_eq!(cache.groupings(), 2);
        // The next visit uses the labels there on entry.
        cache.places(&r2, Some(&LabelIndex), true);
        assert_eq!(cache.groupings(), 3, "labels known on entry are used");
        // An unreadable folder has no places.
        let bad = Arc::new(HighlightsRead::Unreadable("could not read Highlights".into()));
        assert!(cache.places(&bad, None, true).is_empty());
    }
}
