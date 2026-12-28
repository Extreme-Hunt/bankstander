//! The Highlights screen's model: tile markers grouped into places, and the grouping kept
//! for a visit; the place names searched, and the NPCs Tag all offers. No UI;
//! `ui::highlights` draws it.
//!
//! A marker's place is the nearest of the game's world-map labels when they are known
//! ([`LabelIndex`]), so markers near one name are one place; a marker with no label near
//! (or with no labels known) groups by map region, named after the region's centre in
//! world tiles ("Around 3232, 3232"), never by a region number. Named places are listed
//! first, by name, then those by position. A visit's grouping is kept: labels arriving
//! while the list is shown never regroup it.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use osrs_formats::{floor_name, TileMarker};
use osrs_menus::{MapLabel, NpcTag, LABEL_LARGE};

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

    /// The label nearest the tile at `x`, `y` within [`LABEL_RADIUS`] (its name names the
    /// tile's place): one on
    /// `plane` if any is that near, else one on any floor. Equally near, the name first
    /// in order wins.
    pub fn nearest(&self, x: u32, y: u32, plane: u8) -> Option<&MapLabel> {
        let r = LABEL_RADIUS;
        let mut same: Option<(u64, &str, usize)> = None;
        let mut any: Option<(u64, &str, usize)> = None;
        for bx in x.saturating_sub(r) / BUCKET..=x.saturating_add(r) / BUCKET {
            for by in y.saturating_sub(r) / BUCKET..=y.saturating_add(r) / BUCKET {
                for &i in self.buckets.get(&(bx, by)).into_iter().flatten() {
                    let l = &self.labels[i];
                    let (dx, dy) = (u64::from(l.x.abs_diff(x)), u64::from(l.y.abs_diff(y)));
                    let d = dx * dx + dy * dy;
                    if d > u64::from(r * r) {
                        continue;
                    }
                    let this = Some((d, l.name.as_str(), i));
                    if l.plane == plane && (same.is_none() || this < same) {
                        same = this;
                    }
                    if any.is_none() || this < any {
                        any = this;
                    }
                }
            }
        }
        same.or(any).map(|(_, _, i)| &self.labels[i])
    }

    /// The labels whose name holds `query` (any case; nothing for a blank query): those
    /// whose name starts with it first, then A-Z, a name at one spot once; at most
    /// `limit`.
    pub fn search(&self, query: &str, limit: usize) -> Vec<&MapLabel> {
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            return Vec::new();
        }
        let mut found: Vec<(bool, String, &MapLabel)> = self.labels.iter().filter_map(|l| {
            let lower = l.name.to_lowercase();
            lower.contains(&q).then(|| (!lower.starts_with(&q), lower, l))
        }).collect();
        found.sort_by(|a, b| (a.0, &a.1, &a.2.name, a.2.x, a.2.y, a.2.plane).cmp(&(b.0, &b.1, &b.2.name, b.2.x, b.2.y, b.2.plane)));
        found.dedup_by(|a, b| a.2.name == b.2.name && a.2.x == b.2.x && a.2.y == b.2.y);
        found.into_iter().take(limit).map(|(_, _, l)| l).collect()
    }
}

/// `name` as shown: without the game's markup (`<col=ff9040>`, `</col>` and the like),
/// which some NPC names carry. Text with no `<` is returned as it is.
pub fn strip_markup(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut rest = name;
    while let Some(open) = rest.find('<') {
        out.push_str(&rest[..open]);
        match rest[open..].find('>') {
            Some(close) => rest = &rest[open + close + 1..],
            None => {
                // A lone "<" is text.
                out.push_str(&rest[open..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

/// One NPC Tag all offers: an index into the menus' tags, and its name as shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagChoice {
    pub tag: usize,
    /// The name without markup (see [`strip_markup`]): shown, and searched lower-cased.
    pub shown: String,
    lower: String,
}

/// The NPCs Tag all offers, in the order they are listed: by the name as shown (any case
/// first, then as spelled), then by the options in their slots.
pub fn tag_choices(tags: &[NpcTag]) -> Vec<TagChoice> {
    let mut out: Vec<TagChoice> = tags
        .iter()
        .enumerate()
        .map(|(tag, t)| {
            let shown = strip_markup(&t.name);
            TagChoice { tag, lower: shown.to_lowercase(), shown }
        })
        .collect();
    out.sort_by(|a, b| (&a.lower, &a.shown, &tags[a.tag].options).cmp(&(&b.lower, &b.shown, &tags[b.tag].options)));
    out
}

/// The choices whose shown name holds `query` (any case); none for a blank query.
pub fn matching<'a>(choices: &'a [TagChoice], query: &str) -> Vec<&'a TagChoice> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Vec::new();
    }
    choices.iter().filter(|c| c.lower.contains(&q)).collect()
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
/// name (in any case first, then exactly, then by the label's position and floor), then
/// those named by position by their region's centre, west to east, then south to north
/// (numbers in order, not as text). A label is known by its name and position, so two
/// labels of one name are two places.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum PlaceKey {
    /// The name lower-cased, the name, x, y, plane.
    Label(String, String, u32, u32, u8),
    Around(i32, i32),
}

impl PlaceKey {
    fn label(l: &MapLabel) -> PlaceKey {
        PlaceKey::Label(l.name.to_lowercase(), l.name.clone(), l.x, l.y, l.plane)
    }

    /// Its name. `shared`: another place has the same label name, so the label's
    /// position tells them apart ("Test cellar (near 3200, 9600)"); `stacked`: one with
    /// the same name and position too (another floor), so its floor is added.
    fn name(&self, shared: bool, stacked: bool) -> String {
        match self {
            PlaceKey::Label(_, n, x, y, plane) if stacked => format!("{n} (near {x}, {y}, {})", floor_name(*plane)),
            PlaceKey::Label(_, n, x, y, _) if shared => format!("{n} (near {x}, {y})"),
            PlaceKey::Label(_, n, ..) => n.clone(),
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
/// name; a name two places share has the label's position added), else by map region
/// (named "Around x, y", listed by position).
pub fn group_markers(markers: &[TileMarker], labels: Option<&LabelIndex>) -> Vec<Place> {
    let mut by_key: BTreeMap<PlaceKey, Vec<usize>> = BTreeMap::new();
    for (i, m) in markers.iter().enumerate() {
        let near = labels.and_then(|l| l.nearest(m.x.max(0) as u32, m.y.max(0) as u32, m.plane));
        let key = near.map_or_else(|| around(m), PlaceKey::label);
        by_key.entry(key).or_default().push(i);
    }
    let mut names: HashMap<&str, usize> = HashMap::new();
    let mut spots: HashMap<(&str, u32, u32), usize> = HashMap::new();
    for key in by_key.keys() {
        if let PlaceKey::Label(_, n, x, y, _) = key {
            *names.entry(n.as_str()).or_default() += 1;
            *spots.entry((n.as_str(), *x, *y)).or_default() += 1;
        }
    }
    by_key
        .iter()
        .map(|(key, markers)| {
            let (shared, stacked) = match key {
                PlaceKey::Label(_, n, x, y, _) => (names[n.as_str()] > 1, spots[&(n.as_str(), *x, *y)] > 1),
                PlaceKey::Around(..) => (false, false),
            };
            Place { name: key.name(shared, stacked), markers: markers.clone() }
        })
        .collect()
}

/// The places of one Highlights read, kept while it is shown: grouped again only for
/// another read, or on opening the list (with the labels there then). Labels arriving,
/// changing or going while it shows never regroup it: another read is grouped with the
/// labels the list was opened with.
#[derive(Default)]
pub struct PlaceCache {
    /// What the places were grouped from: the read and the labels used (if any).
    of: Option<(Arc<HighlightsRead>, Option<Arc<LabelIndex>>)>,
    /// The labels there when the list was last opened.
    on_entry: Option<Arc<LabelIndex>>,
    places: Vec<Place>,
    /// How many groupings were made (tests).
    groupings: usize,
}

/// Whether `a` and `b` are the same labels (or both none).
fn same_labels(a: Option<&Arc<LabelIndex>>, b: Option<&Arc<LabelIndex>>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    }
}

impl PlaceCache {
    /// The places of `read`'s markers. `entering`: the list was just opened, so the labels
    /// there now (`labels`) are used from here on; otherwise `labels` is not looked at.
    pub fn places(&mut self, read: &Arc<HighlightsRead>, labels: Option<&Arc<LabelIndex>>, entering: bool) -> &[Place] {
        if entering {
            self.on_entry = labels.cloned();
        }
        let same = self.of.as_ref().is_some_and(|(r, l)| Arc::ptr_eq(r, read) && same_labels(l.as_ref(), self.on_entry.as_ref()));
        if !same {
            self.places = match &**read {
                HighlightsRead::Read(h) => group_markers(&h.markers, self.on_entry.as_deref()),
                HighlightsRead::Unreadable(_) => Vec::new(),
            };
            self.of = Some((read.clone(), self.on_entry.clone()));
            self.groupings += 1;
        }
        &self.places
    }

    /// Whether the places shown were grouped with labels (as they were when the list was
    /// opened): else they are named by position.
    pub fn grouped_with_labels(&self) -> bool {
        self.of.as_ref().is_some_and(|(_, l)| l.is_some())
    }

    /// Whether the places are of another read than `read` (or none yet).
    #[cfg(test)]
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
        assert_eq!(ix.nearest(3200, 3200, 0).map(|l| l.name.as_str()), Some("Testville"), "on it");
        assert_eq!(ix.nearest(3240, 3210, 0).map(|l| l.name.as_str()), Some("Testville"), "the nearer of two");
        assert_eq!(ix.nearest(3260, 3200, 0).map(|l| l.name.as_str()), Some("Testmoor"), "a medium label names too");
        // 48 tiles straight-line: 48 west names, 34 west and 34 south (48.08) doesn't.
        assert_eq!(ix.nearest(3152, 3200, 0).map(|l| l.name.as_str()), Some("Testville"));
        assert_eq!(ix.nearest(3151, 3200, 0).map(|l| l.name.as_str()), None);
        assert_eq!(ix.nearest(3166, 3166, 0).map(|l| l.name.as_str()), None);
        // Across a region's edge (3200 is region 50's first tile; 3190 is region 49's).
        let edge = LabelIndex::new(&[label("Testford", 0, 3191, 3263, 0)]);
        assert_eq!(edge.nearest(3230, 3270, 0).map(|l| l.name.as_str()), Some("Testford"));
        // Near the world's edge, nothing wraps.
        let corner = LabelIndex::new(&[label("Testcorner", 0, 0, 0, 0)]);
        assert_eq!(corner.nearest(10, 10, 0).map(|l| l.name.as_str()), Some("Testcorner"));
        assert_eq!(LabelIndex::new(&[]).nearest(3200, 3200, 0).map(|l| l.name.as_str()), None);
        assert_eq!(LabelIndex::new(&[label(" ", 0, 3200, 3200, 0)]).nearest(3200, 3200, 0).map(|l| l.name.as_str()), None, "a blank name names nothing");
    }

    #[test]
    fn nearest_prefers_same_floor() {
        let ix = LabelIndex::new(&[label("Testville", 0, 3200, 3200, 0), label("Testville Tower", 1, 3230, 3200, 0)]);
        assert_eq!(ix.nearest(3201, 3200, 1).map(|l| l.name.as_str()), Some("Testville Tower"), "upstairs, the farther label upstairs");
        assert_eq!(ix.nearest(3229, 3200, 0).map(|l| l.name.as_str()), Some("Testville"), "downstairs, the label downstairs");
        // No label on the marker's floor near: the nearest on any floor.
        assert_eq!(ix.nearest(3195, 3200, 2).map(|l| l.name.as_str()), Some("Testville"));
        assert_eq!(ix.nearest(3240, 3200, 3).map(|l| l.name.as_str()), Some("Testville Tower"));
    }

    #[test]
    fn large_labels_never_names() {
        let ix = LabelIndex::new(&[label("Kingdom of Testia", 0, 3200, 3200, LABEL_LARGE), label("Testville", 0, 3240, 3200, 0)]);
        assert_eq!(ix.nearest(3200, 3200, 0).map(|l| l.name.as_str()), Some("Testville"), "the large label on the tile is passed over");
        assert_eq!(ix.nearest(3160, 3200, 0).map(|l| l.name.as_str()), None, "and never names, even alone");
    }

    #[test]
    fn nearest_tie_breaks_by_name() {
        // Equally near (10 tiles), in either order given: the name first in order.
        for labels in [[label("Testwick", 0, 3210, 3200, 0), label("Testbury", 0, 3190, 3200, 0)], [label("Testbury", 0, 3200, 3190, 0), label("Testwick", 0, 3200, 3210, 0)]] {
            assert_eq!(LabelIndex::new(&labels).nearest(3200, 3200, 0).map(|l| l.name.as_str()), Some("Testbury"));
        }
    }

    #[test]
    fn place_names_sorted_in_any_case() {
        let ix = LabelIndex::new(&[label("beta", 0, 1000, 1000, 0), label("Alpha", 0, 2000, 2000, 0), label("Gamma", 0, 3000, 3000, 0)]);
        let ms = [marker(0, 3000, 3000), marker(0, 1000, 1000), marker(0, 2000, 2000)];
        let names: Vec<String> = group_markers(&ms, Some(&ix)).into_iter().map(|p| p.name).collect();
        assert_eq!(names, ["Alpha", "beta", "Gamma"], "not capitals first");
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
    fn same_name_far_apart_two_places_told_apart() {
        let ix = LabelIndex::new(&[label("Test cellar", 0, 3200, 9600, 0), label("Test cellar", 0, 2600, 9500, 0), label("Testville", 0, 3200, 3200, 0)]);
        let ms = [marker(0, 3205, 9605), marker(0, 2601, 9501), marker(0, 3199, 9599), marker(0, 3201, 3201)];
        let named: Vec<(String, Vec<usize>)> = group_markers(&ms, Some(&ix)).into_iter().map(|p| (p.name, p.markers)).collect();
        let want = [("Test cellar (near 2600, 9500)", vec![1]), ("Test cellar (near 3200, 9600)", vec![0, 2]), ("Testville", vec![3])];
        assert_eq!(named, want.map(|(n, m)| (n.to_string(), m)), "two places, each with its label's position; a unique name plain");
        // The same name at the same place on two floors: the floor tells them apart.
        let ix = LabelIndex::new(&[label("Test cellar", 0, 3200, 9600, 0), label("Test cellar", 1, 3200, 9600, 0)]);
        let names: Vec<String> = group_markers(&[marker(0, 3200, 9600), marker(1, 3200, 9600)], Some(&ix)).into_iter().map(|p| p.name).collect();
        assert_eq!(names, ["Test cellar (near 3200, 9600, Ground)", "Test cellar (near 3200, 9600, Floor 1)"]);
        // Only one of them with markers near: plain.
        let names: Vec<String> = group_markers(&ms[..1], Some(&ix)).into_iter().map(|p| p.name).collect();
        assert_eq!(names, ["Test cellar"]);
    }

    #[test]
    fn grouping_kept_per_read_and_never_redone_while_shown() {
        let labels = Arc::new(LabelIndex::new(&[label("Testville", 0, 3200, 3200, 0)]));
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
        assert_eq!(cache.places(&r2, Some(&labels), false)[1].name, "Around 3232, 3232");
        assert_eq!(cache.groupings(), 2);
        cache.places(&r2, Some(&labels), false);
        assert_eq!(cache.groupings(), 2);
        // The next visit uses the labels there on entry.
        assert_eq!(cache.places(&r2, Some(&labels), true)[0].name, "Testville");
        assert_eq!(cache.groupings(), 3, "labels known on entry are used");
        assert!(cache.grouped_with_labels());
        // Labels going (or changing) mid-visit: kept as grouped, and so is another read.
        cache.places(&r2, None, false);
        assert_eq!((cache.groupings(), cache.grouped_with_labels()), (3, true), "losing labels doesn't regroup");
        let other = Arc::new(LabelIndex::new(&[label("Testford", 0, 3200, 3200, 0)]));
        cache.places(&r2, Some(&other), false);
        assert_eq!(cache.groupings(), 3);
        let r3 = read(vec![marker(0, 3203, 3205)]);
        assert_eq!(cache.places(&r3, None, false)[0].name, "Testville", "a new read grouped with the labels of entry");
        // Opening again: the same labels keep the grouping; other labels (a Refresh) regroup.
        cache.places(&r3, None, true);
        cache.places(&r3, Some(&labels), true);
        let n = cache.groupings();
        cache.places(&r3, Some(&labels), true);
        assert_eq!(cache.groupings(), n, "the same labels on entry: kept");
        assert_eq!(cache.places(&r3, Some(&other), true)[0].name, "Testford", "other labels on entry: regrouped");
        // An unreadable folder has no places.
        let bad = Arc::new(HighlightsRead::Unreadable("could not read Highlights".into()));
        assert!(cache.places(&bad, None, true).is_empty());
    }

    #[test]
    fn markup_stripped_for_showing() {
        assert_eq!(strip_markup("Testman"), "Testman");
        assert_eq!(strip_markup("<col=ff9040>Testman</col>"), "Testman");
        assert_eq!(strip_markup("Test <col=00ffff>guard</col> (level-3)"), "Test guard (level-3)");
        assert_eq!(strip_markup("Odd < name"), "Odd < name", "a lone < is text");
    }

    /// Shown and sorted by the name without markup, kept by the tag's own (raw) name;
    /// searched in any case.
    #[test]
    fn tag_choices_sort_and_search_by_shown_name() {
        let tag = |name: &str, first: &str| NpcTag { name: name.into(), options: [first.into(), String::new(), String::new(), String::new(), String::new()] };
        let tags = vec![tag("Zz testman", "Talk-to"), tag("<col=ff9040>Atest guard</col>", "Attack"), tag("btestman", ""), tag("Btestman", "Talk-to")];
        let choices = tag_choices(&tags);
        let shown: Vec<&str> = choices.iter().map(|c| c.shown.as_str()).collect();
        assert_eq!(shown, ["Atest guard", "Btestman", "btestman", "Zz testman"]);
        assert_eq!(tags[choices[0].tag].name, "<col=ff9040>Atest guard</col>", "the raw name is kept");
        let found: Vec<&str> = matching(&choices, "TESTMAN").iter().map(|c| c.shown.as_str()).collect();
        assert_eq!(found, ["Btestman", "btestman", "Zz testman"]);
        assert!(matching(&choices, "col").is_empty(), "the markup is never searched");
        assert!(matching(&choices, "  ").is_empty());
    }

    #[test]
    fn place_search_prefix_first_each_spot_once() {
        let ix = LabelIndex::new(&[
            label("Testford Mill", 0, 10, 10, 0),
            label("Old Testford", 0, 20, 20, 0),
            label("Testford", 0, 30, 30, 1),
            label("Testford", 1, 30, 30, 1),
            label("Testford", 0, 900, 900, 1),
            label("Kingdom of Testford", 0, 40, 40, LABEL_LARGE),
        ]);
        let found: Vec<(&str, u32)> = ix.search("testford", 10).iter().map(|l| (l.name.as_str(), l.x)).collect();
        assert_eq!(found, [("Testford", 30), ("Testford", 900), ("Testford Mill", 10), ("Old Testford", 20)]);
        assert_eq!(ix.search("testford", 2).len(), 2);
        assert!(ix.search(" ", 10).is_empty());
    }
}
